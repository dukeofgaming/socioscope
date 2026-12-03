use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

use crate::okf::{self, Bundle};
use crate::srt::{self, Cue};

#[derive(Clone, Debug)]
pub struct Recording {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub source: Option<PathBuf>,
    pub srt_path: Option<PathBuf>,
    pub cues: Vec<Cue>,
    pub duration_ms: u64,
    pub peaks: Vec<f32>,
    pub sample: bool,
    pub order: i32,
    pub from_pipeline: bool,
    pub bundle: Bundle,
    pub dir: PathBuf,
}

#[derive(Deserialize)]
struct SessionFile {
    id: Option<String>,
    title: String,
    detail: String,
    source: Option<String>,
    srt: Option<String>,
    duration_ms: Option<u64>,
    order: Option<i32>,
    #[serde(default)]
    sample: bool,
}

pub fn library_root() -> PathBuf {
    if let Ok(path) = std::env::var("SOCIOSCOPE_LIBRARY") {
        return PathBuf::from(path);
    }
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../library");
    if dev.exists() {
        return dev;
    }
    PathBuf::from("library")
}

pub fn repo_root() -> PathBuf {
    library_root()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(library_root)
}

pub fn pretty_path(path: &Path) -> String {
    let cleaned = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let root = fs::canonicalize(repo_root()).unwrap_or_else(|_| repo_root());
    cleaned
        .strip_prefix(&root)
        .map(|rel| rel.display().to_string())
        .unwrap_or_else(|_| cleaned.display().to_string())
}

pub fn load_library() -> Vec<Recording> {
    let mut recordings = Vec::new();
    collect(&library_root(), 0, &mut recordings);
    recordings.sort_by(|a, b| a.order.cmp(&b.order).then(a.title.cmp(&b.title)));
    recordings
}

fn collect(dir: &Path, depth: usize, out: &mut Vec<Recording>) {
    if depth > 2 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let session_path = path.join("session.json");
        if session_path.exists() {
            if let Some(recording) = load_session(&path, &session_path) {
                out.push(recording);
            }
            continue;
        }
        if depth < 2 {
            collect(&path, depth + 1, out);
        }
    }
}

pub fn import_srt(source: &Path) -> Result<String, String> {
    let name = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("captions");
    let title = name.replace(['_', '-'], " ");
    let (dir, id) = fresh_dir("imports", &slugify(name))?;
    let srt_name = "captions.srt";
    fs::copy(source, dir.join(srt_name)).map_err(|err| err.to_string())?;
    write_session(&dir, &id, &title, "Imported captions", None, Some(srt_name), 0)?;
    okf::seed(&dir, &title, "Imported captions").map_err(|err| err.to_string())?;
    Ok(id)
}

pub fn fresh_dir(group: &str, slug: &str) -> Result<(PathBuf, String), String> {
    let parent = library_root().join(group);
    fs::create_dir_all(&parent).map_err(|err| err.to_string())?;
    let mut index = 0;
    loop {
        let name = if index == 0 {
            slug.to_string()
        } else {
            format!("{slug}-{index}")
        };
        let dir = parent.join(&name);
        if !dir.exists() {
            fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
            return Ok((dir, format!("{group}/{name}")));
        }
        index += 1;
        if index > 1000 {
            return Err("Could not find a free session name.".into());
        }
    }
}

pub fn write_session(
    dir: &Path,
    id: &str,
    title: &str,
    detail: &str,
    source: Option<&str>,
    srt: Option<&str>,
    duration_ms: u64,
) -> Result<(), String> {
    let mut session = serde_json::Map::new();
    session.insert("id".into(), serde_json::json!(id));
    session.insert("title".into(), serde_json::json!(title));
    session.insert("detail".into(), serde_json::json!(detail));
    if let Some(source) = source {
        session.insert("source".into(), serde_json::json!(source));
    }
    if let Some(srt) = srt {
        session.insert("srt".into(), serde_json::json!(srt));
    }
    session.insert("duration_ms".into(), serde_json::json!(duration_ms));
    session.insert("order".into(), serde_json::json!(100));
    let text = serde_json::to_string_pretty(&session).map_err(|err| err.to_string())? + "\n";
    fs::write(dir.join("session.json"), text).map_err(|err| err.to_string())
}

pub fn store_peaks(dir: &Path, source: &Path) {
    let peaks = waveform(source, 960);
    if peaks.is_empty() {
        return;
    }
    if let Ok(text) = serde_json::to_string(&peaks) {
        let _ = fs::write(dir.join("peaks.json"), text);
    }
}

pub fn waveform(path: &Path, buckets: usize) -> Vec<f32> {
    let output = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            &path.to_string_lossy(),
            "-ac",
            "1",
            "-ar",
            "4000",
            "-f",
            "f32le",
            "-",
        ])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() || output.stdout.len() < 4 {
        return Vec::new();
    }
    let samples = output.stdout.len() / 4;
    let mut values = Vec::with_capacity(samples);
    for chunk in output.stdout.chunks_exact(4) {
        values.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]).abs());
    }
    if values.is_empty() {
        return Vec::new();
    }
    let buckets = buckets.max(1);
    let size = (values.len() / buckets).max(1);
    let mut peaks = Vec::with_capacity(buckets);
    for index in 0..buckets {
        let start = index * size;
        if start >= values.len() {
            break;
        }
        let end = (start + size).min(values.len());
        let peak = values[start..end].iter().copied().fold(0.0, f32::max);
        peaks.push((peak * 2.6).clamp(0.0, 1.0));
    }
    peaks
}

fn load_session(dir: &Path, session_path: &Path) -> Option<Recording> {
    let raw = fs::read_to_string(session_path).ok()?;
    let session: SessionFile = serde_json::from_str(&raw).ok()?;
    let source = session
        .source
        .as_deref()
        .map(|path| resolve(dir, path))
        .filter(|path| path.exists());
    let authored = session.srt.as_deref().map(|path| resolve(dir, path));
    let pipeline = source.as_ref().and_then(|path| pipeline_srt(path)).filter(|path| path.exists());
    let (srt_path, from_pipeline) = if let Some(path) = pipeline {
        (Some(path), true)
    } else {
        (authored.filter(|path| path.exists()), false)
    };
    let cues = srt_path
        .as_ref()
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|text| srt::parse_srt(&text))
        .unwrap_or_default();
    let peaks = fs::read_to_string(dir.join("peaks.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let duration_ms = session
        .duration_ms
        .or_else(|| cues.last().map(|cue| cue.end_ms))
        .unwrap_or(0);
    let id = session
        .id
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| dir.file_name().and_then(|name| name.to_str()).unwrap_or("session").to_string());
    Some(Recording {
        id,
        title: session.title,
        detail: session.detail,
        source,
        srt_path,
        cues,
        duration_ms,
        peaks,
        sample: session.sample,
        order: session.order.unwrap_or(50),
        from_pipeline,
        bundle: okf::load(dir),
        dir: dir.to_path_buf(),
    })
}

fn pipeline_srt(source: &Path) -> Option<PathBuf> {
    let stem = source.file_stem()?;
    Some(source.parent()?.join(stem).join("diarized_transcription.srt"))
}

fn resolve(base: &Path, path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

pub fn slugify(name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() { "session".to_string() } else { slug }
}

#[cfg(test)]
pub(crate) fn with_temp_library<T>(f: impl FnOnce(&Path) -> T) -> T {
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("socioscope-lib-{nanos}"));
    fs::create_dir_all(&dir).unwrap();
    let previous = std::env::var_os("SOCIOSCOPE_LIBRARY");
    unsafe {
        std::env::set_var("SOCIOSCOPE_LIBRARY", &dir);
    }
    let result = f(&dir);
    match previous {
        Some(value) => unsafe {
            std::env::set_var("SOCIOSCOPE_LIBRARY", value);
        },
        None => unsafe {
            std::env::remove_var("SOCIOSCOPE_LIBRARY");
        },
    }
    let _ = fs::remove_dir_all(&dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_imports_join_the_library() {
        with_temp_library(|root| {
            let dir = root.join("imports").join("opening");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("captions.srt"), "1\n00:00:00,000 --> 00:00:01,000\nHello\n").unwrap();
            write_session(&dir, "imports/opening", "Opening", "Imported captions", None, Some("captions.srt"), 1000).unwrap();
            let loaded = load_library();
            assert_eq!(loaded.len(), 1);
            assert_eq!(loaded[0].id, "imports/opening");
            assert_eq!(loaded[0].cues.len(), 1);
        });
    }
}
