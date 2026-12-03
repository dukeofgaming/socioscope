use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::config;
use crate::library;

const CATALOG: &str = include_str!("../../rust/socioscope/models/catalog.yaml");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub role: String,
    pub engine: String,
    pub runtime: String,
    pub size: String,
    pub state: String,
    pub active: bool,
}

#[derive(Debug, Deserialize)]
struct Catalog {
    models: Vec<Model>,
}

#[derive(Debug, Deserialize, Clone)]
struct Model {
    id: String,
    name: String,
    role: String,
    runtime: String,
    engine: String,
    files: Vec<Weight>,
}

#[derive(Debug, Deserialize, Clone)]
struct Weight {
    url: String,
    filename: String,
    bytes: u64,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, Default)]
struct Active {
    #[serde(default)]
    transcription: String,
    #[serde(default)]
    diarization: String,
}

pub fn list() -> Vec<Row> {
    let Ok(catalog) = serde_yaml::from_str::<Catalog>(CATALOG) else {
        return Vec::new();
    };
    let dir = models_dir();
    let active = read_active(&dir);
    catalog
        .models
        .iter()
        .map(|model| {
            let total: u64 = model.files.iter().map(|file| file.bytes).sum();
            let ready = model.files.iter().all(|file| file_ready(&dir, &model.id, file));
            let active = ready
                && (active.transcription == model.id || active.diarization == model.id);
            Row {
                id: model.id.clone(),
                name: model.name.clone(),
                role: model.role.clone(),
                engine: model.engine.clone(),
                runtime: model.runtime.clone(),
                size: format_size(total),
                state: if ready { "ready".into() } else { "missing".into() },
                active,
            }
        })
        .collect()
}

pub fn download(id: &str) -> Result<String, String> {
    let model = find(id)?;
    let dir = models_dir();
    fs::create_dir_all(dir.join(&model.id)).map_err(|err| err.to_string())?;
    let token = config::load().saved_token().to_string();
    for file in &model.files {
        if file_ready(&dir, &model.id, file) {
            continue;
        }
        let dest = placed(&dir, &model.id, &file.filename)?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let partial = PathBuf::from(format!("{}.partial", dest.display()));
        let status = Command::new("curl")
            .args(curl_args(&file.url, &partial, &token))
            .stdin(Stdio::null())
            .output()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    "curl is not installed".to_string()
                } else {
                    err.to_string()
                }
            })?;
        if !status.status.success() {
            let detail = String::from_utf8_lossy(&status.stderr);
            let detail = detail.trim();
            return Err(if detail.is_empty() {
                format!("Could not download {}.", file.filename)
            } else {
                detail.to_string()
            });
        }
        if let Some(expected) = &file.sha256 {
            let actual = sha256_file(&partial)?;
            if !actual.eq_ignore_ascii_case(expected) {
                let _ = fs::remove_file(&partial);
                return Err(format!("{} failed its checksum.", file.filename));
            }
        }
        let size = fs::metadata(&partial).map(|meta| meta.len()).unwrap_or(0);
        if file.bytes > 0 && size != file.bytes {
            return Err(format!(
                "{} is {size} bytes, expected {}.",
                file.filename, file.bytes
            ));
        }
        fs::rename(&partial, &dest).map_err(|err| err.to_string())?;
    }
    Ok(format!("Downloaded {}.", model.name))
}

pub enum Choice {
    Whisper(String),
    CliOnly { name: String, engine: String },
}

pub fn choice(id: &str) -> Result<Choice, String> {
    let model = find(id)?;
    let dir = models_dir();
    if !model.files.iter().all(|file| file_ready(&dir, &model.id, file)) {
        return Err(format!("Download {} first.", model.name));
    }
    if model.engine == "whisper" {
        let file = model
            .files
            .iter()
            .find(|file| file.filename.ends_with(".bin"))
            .or_else(|| model.files.first())
            .ok_or_else(|| format!("{} has no weight file.", model.name))?;
        let path = placed(&dir, &model.id, &file.filename)?;
        return Ok(Choice::Whisper(path.display().to_string()));
    }
    Ok(Choice::CliOnly {
        name: model.name,
        engine: model.engine,
    })
}

pub fn mark(id: &str) -> Result<(), String> {
    let model = find(id)?;
    let dir = models_dir();
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let mut active = read_active(&dir);
    if model.role == "diarization" {
        active.diarization = model.id;
    } else {
        active.transcription = model.id;
    }
    let text = serde_yaml::to_string(&active).map_err(|err| err.to_string())?;
    fs::write(dir.join("active.yaml"), text).map_err(|err| err.to_string())
}

pub fn curl_args(url: &str, dest: &Path, token: &str) -> Vec<String> {
    let mut args = vec![
        "-L".into(),
        "--fail".into(),
        "-sS".into(),
        "--retry".into(),
        "3".into(),
        "--retry-delay".into(),
        "1".into(),
        "-C".into(),
        "-".into(),
        "--output".into(),
        dest.display().to_string(),
    ];
    let token = token.trim();
    if url.starts_with("https://huggingface.co/") && !token.is_empty() && !token.contains('<') {
        args.push("-H".into());
        args.push(format!("Authorization: Bearer {token}"));
    }
    args.push(url.into());
    args
}

fn models_dir() -> PathBuf {
    if let Ok(path) = std::env::var("SOCIOSCOPE_MODELS") {
        if !path.trim().is_empty() {
            return PathBuf::from(path);
        }
    }
    library::repo_root().join("socioscope-models")
}

fn find(id: &str) -> Result<Model, String> {
    let catalog: Catalog = serde_yaml::from_str(CATALOG).map_err(|err| err.to_string())?;
    catalog
        .models
        .into_iter()
        .find(|model| model.id == id)
        .ok_or_else(|| format!("No model named {id}."))
}

fn file_ready(dir: &Path, id: &str, file: &Weight) -> bool {
    placed(dir, id, &file.filename)
        .ok()
        .and_then(|path| fs::metadata(path).ok())
        .is_some_and(|meta| file.bytes == 0 || meta.len() == file.bytes)
}

fn placed(dir: &Path, id: &str, filename: &str) -> Result<PathBuf, String> {
    if !id.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-') {
        return Err(format!("Model id {id} is not a safe name."));
    }
    if filename.is_empty()
        || filename.starts_with('/')
        || filename.contains('\\')
        || filename.split('/').any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(format!("Refusing to store {filename}."));
    }
    Ok(dir.join(id).join(filename))
}

fn read_active(dir: &Path) -> Active {
    fs::read_to_string(dir.join("active.yaml"))
        .ok()
        .and_then(|text| serde_yaml::from_str(&text).ok())
        .unwrap_or_default()
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|err| err.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|err| err.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn format_size(bytes: u64) -> String {
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 100.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shelf_lists_whisper_and_keeps_the_token_off_public_urls() {
        let rows = list();
        assert!(rows.iter().any(|row| row.id == "whisper-tiny-en" && row.engine == "whisper"));
        assert!(rows.iter().any(|row| row.role == "diarization"));
        let open = curl_args(
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-tiny.en.bin",
            Path::new("/tmp/model.partial"),
            "",
        );
        assert!(!open.iter().any(|arg| arg.contains("Authorization")));
        let gated = curl_args(
            "https://huggingface.co/pyannote/speaker-diarization-3.1/resolve/main/config.yaml",
            Path::new("/tmp/model.partial"),
            "hf_example",
        );
        assert!(gated.iter().any(|arg| arg == "Authorization: Bearer hf_example"));
        let elsewhere = curl_args("https://example.com/model.bin", Path::new("/tmp/model.partial"), "hf_example");
        assert!(!elsewhere.iter().any(|arg| arg.contains("Authorization")));
    }
}
