use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crate::library;
use crate::okf;

const AUDIO_EXTENSIONS: &[&str] = &["wav", "mp3", "m4a", "flac", "ogg", "aac", "mp4"];

struct Take {
    child: std::process::Child,
    id: String,
    dir: PathBuf,
    wav: PathBuf,
    started: Instant,
}

static TAKE: Mutex<Option<Take>> = Mutex::new(None);
static STOPPING: AtomicBool = AtomicBool::new(false);

pub fn import_audio(source: &Path) -> Result<String, String> {
    if !source.is_file() {
        return Err("That audio file is missing.".into());
    }
    let extension = source
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !AUDIO_EXTENSIONS.contains(&extension.as_str()) {
        return Err("Use a wav, mp3, m4a, flac, ogg, aac, or mp4 file.".into());
    }
    let stem = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("audio");
    let title = stem.replace(['_', '-'], " ");
    let (dir, id) = library::fresh_dir("imports", &library::slugify(stem))?;
    let filename = format!("audio.{extension}");
    let dest = dir.join(&filename);
    fs::copy(source, &dest).map_err(|err| err.to_string())?;
    finish_audio(&dir, &id, &title, "Imported audio", &filename, &dest)?;
    Ok(id)
}

pub fn is_live() -> bool {
    TAKE.lock().map(|slot| slot.is_some()).unwrap_or(false)
}

pub fn stopping() -> bool {
    STOPPING.load(Ordering::Relaxed)
}

pub fn request_stop() {
    STOPPING.store(true, Ordering::Relaxed);
}

pub fn elapsed_ms() -> Option<u64> {
    TAKE.lock().ok()?.as_ref().map(|take| {
        take.started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    })
}

pub fn start_take() -> Result<(), String> {
    if is_live() {
        return Err("A recording is already running.".into());
    }
    let (stamp, _) = chicago_clock();
    let (dir, id) = library::fresh_dir("recordings", &format!("take-{stamp}"))?;
    let wav = dir.join("audio.wav");
    let mut command = Command::new("ffmpeg");
    command
        .args(capture_args(&wav))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // A parent that ignores SIGINT would otherwise leave ffmpeg unable to
    // finish the wav when Stop arrives.
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            Ok(())
        });
    }
    let mut child = command.spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                "ffmpeg is not installed".to_string()
            } else {
                err.to_string()
            }
        })?;
    thread::sleep(Duration::from_millis(200));
    if let Some(status) = child.try_wait().map_err(|err| err.to_string())? {
        let detail = read_stderr(&mut child);
        let _ = fs::remove_dir_all(&dir);
        return Err(if detail.is_empty() {
            format!("The microphone did not start ({status}).")
        } else {
            detail
        });
    }
    let mut slot = TAKE.lock().map_err(|err| err.to_string())?;
    *slot = Some(Take {
        child,
        id,
        dir,
        wav,
        started: Instant::now(),
    });
    Ok(())
}

pub fn stop_take() -> Result<String, String> {
    STOPPING.store(true, Ordering::Relaxed);
    let take = {
        let mut slot = TAKE.lock().map_err(|err| {
            STOPPING.store(false, Ordering::Relaxed);
            err.to_string()
        })?;
        slot.take()
    };
    let Some(mut take) = take else {
        STOPPING.store(false, Ordering::Relaxed);
        return Err("Nothing is recording.".into());
    };
    stop_child(&mut take.child);
    STOPPING.store(false, Ordering::Relaxed);
    if !take.wav.is_file() || fs::metadata(&take.wav).map(|meta| meta.len()).unwrap_or(0) < 44 {
        let detail = read_stderr(&mut take.child);
        let _ = fs::remove_dir_all(&take.dir);
        return Err(if detail.is_empty() {
            "The recording did not produce an audio file.".into()
        } else {
            detail
        });
    }
    let (_, label) = chicago_clock();
    let title = format!("Recording {label}");
    finish_audio(
        &take.dir,
        &take.id,
        &title,
        "Recorded in the studio",
        "audio.wav",
        &take.wav,
    )?;
    Ok(take.id)
}

pub fn poll_failure() -> Option<String> {
    if STOPPING.load(Ordering::Relaxed) {
        return None;
    }
    let mut slot = TAKE.lock().ok()?;
    let take = slot.as_mut()?;
    match take.child.try_wait() {
        Ok(Some(_)) => {
            let detail = read_stderr(&mut take.child);
            *slot = None;
            Some(if detail.is_empty() {
                "The microphone closed.".into()
            } else {
                detail
            })
        }
        _ => None,
    }
}

pub fn capture_args(dest: &Path) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    if cfg!(target_os = "macos") {
        args.extend(["-f".into(), "avfoundation".into(), "-i".into(), ":0".into()]);
    } else if cfg!(target_os = "linux") {
        args.extend(["-f".into(), "pulse".into(), "-i".into(), "default".into()]);
    } else {
        args.extend(["-f".into(), "dshow".into(), "-i".into(), "audio=default".into()]);
    }
    args.extend([
        "-ac".into(),
        "1".into(),
        "-ar".into(),
        "16000".into(),
        "-y".into(),
        dest.display().to_string(),
    ]);
    args
}

fn finish_audio(
    dir: &Path,
    id: &str,
    title: &str,
    detail: &str,
    filename: &str,
    source: &Path,
) -> Result<(), String> {
    let duration_ms = probe_duration_ms(source).unwrap_or(0);
    library::write_session(dir, id, title, detail, Some(filename), None, duration_ms)?;
    library::store_peaks(dir, source);
    okf::seed_audio(dir, title, detail, filename).map_err(|err| err.to_string())?;
    Ok(())
}

pub fn probe_duration_ms(path: &Path) -> Result<u64, String> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
            &path.to_string_lossy(),
        ])
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err("Could not read the audio duration.".into());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let seconds: f64 = text
        .trim()
        .parse()
        .map_err(|_| "Could not read the audio duration.".to_string())?;
    if !seconds.is_finite() || seconds < 0.0 {
        return Err("Could not read the audio duration.".into());
    }
    Ok((seconds * 1000.0).round() as u64)
}

fn chicago_clock() -> (String, String) {
    let output = Command::new("date")
        .env("TZ", "America/Chicago")
        .arg("+%Y%m%d-%H%M|%b %-d, %-I:%M %p CT")
        .output();
    if let Ok(output) = output {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            if let Some((stamp, label)) = text.trim().split_once('|') {
                if !stamp.is_empty() && !label.is_empty() {
                    return (stamp.to_string(), label.to_string());
                }
            }
        }
    }
    ("take".into(), "studio take".into())
}

fn stop_child(child: &mut std::process::Child) {
    let _ = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status();
    let started = Instant::now();
    loop {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        if started.elapsed() > Duration::from_secs(3) {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        thread::sleep(Duration::from_millis(40));
    }
}

fn read_stderr(child: &mut std::process::Child) -> String {
    let Some(stderr) = child.stderr.take() else {
        return String::new();
    };
    let mut text = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::BufReader::new(stderr), &mut text);
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_capture_uses_the_default_pulse_source() {
        let args = capture_args(Path::new("/tmp/take.wav"));
        if cfg!(target_os = "linux") {
            assert!(args.windows(2).any(|pair| pair == ["-f", "pulse"]));
            assert!(args.windows(2).any(|pair| pair == ["-i", "default"]));
        }
        assert!(args.iter().any(|arg| arg.ends_with("take.wav")));
    }

    #[test]
    fn an_audio_file_becomes_a_session() {
        library::with_temp_library(|root| {
            let source = root.join("clip.wav");
            write_tone(&source);
            let id = import_audio(&source).unwrap();
            let loaded = library::load_library();
            let session = loaded.iter().find(|recording| recording.id == id).unwrap();
            assert!(session.cues.is_empty());
            assert!(session.source.as_ref().unwrap().ends_with("audio.wav"));
            assert!(session.duration_ms >= 100);
            assert!(session.dir.join("recording.md").is_file());
        });
    }

    #[test]
    fn a_microphone_take_lands_in_the_library() {
        library::with_temp_library(|_| {
            start_take().unwrap();
            // Pulse can hold the first samples in ffmpeg until Stop flushes them.
            thread::sleep(Duration::from_millis(2_600));
            let id = stop_take().unwrap();
            let loaded = library::load_library();
            let session = loaded.iter().find(|recording| recording.id == id).unwrap();
            assert!(session.source.as_ref().unwrap().is_file());
            assert!(session.duration_ms >= 200);
            assert!(session.title.starts_with("Recording "));
        });
    }

    fn write_tone(path: &Path) {
        let rate = 16_000u32;
        let samples = rate / 5;
        let mut body = Vec::with_capacity(44 + samples as usize * 2);
        body.extend_from_slice(b"RIFF");
        body.extend_from_slice(&(36 + samples * 2).to_le_bytes());
        body.extend_from_slice(b"WAVEfmt ");
        body.extend_from_slice(&16u32.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&rate.to_le_bytes());
        body.extend_from_slice(&(rate * 2).to_le_bytes());
        body.extend_from_slice(&2u16.to_le_bytes());
        body.extend_from_slice(&16u16.to_le_bytes());
        body.extend_from_slice(b"data");
        body.extend_from_slice(&(samples * 2).to_le_bytes());
        for index in 0..samples {
            let sample = ((index as f32 / 18.0).sin() * 8000.0) as i16;
            body.extend_from_slice(&sample.to_le_bytes());
        }
        fs::write(path, body).unwrap();
    }
}
