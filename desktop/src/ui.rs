use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use dioxus::prelude::*;

use crate::audio;
use crate::config::{self, PluginSettings};
use crate::intake;
use crate::library::{self, Recording};
use crate::plugins::{self, FallacyHit, Profile};
use crate::shelf::{self, Row};
use crate::srt::{self, Assessment};
use crate::theme;

const STYLE: &str = include_str!("studio.css");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    Desk,
    Tablet,
    Phone,
    Watch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Session,
    Library,
    Inspect,
    Models,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Cue,
    File,
    Package,
    Fallacies,
    Profile,
}

fn fit_for(width: f64, height: f64) -> Fit {
    if width < 300.0 || (width < 420.0 && height < 280.0) {
        Fit::Watch
    } else if width < 700.0 {
        Fit::Phone
    } else if width < 1180.0 {
        Fit::Tablet
    } else {
        Fit::Desk
    }
}

enum Done {
    Fallacies(Result<(String, Vec<FallacyHit>), String>),
    Profiles(Result<(String, Vec<Profile>), String>),
    Transcribe(String),
    Import(Result<String, String>),
    Audio(Result<String, String>),
    Recorded(Result<String, String>),
    Shelf(Result<String, String>),
    Peaks { id: String, peaks: Vec<f32> },
}

fn jobs() -> &'static Mutex<Vec<Done>> {
    static JOBS: Mutex<Vec<Done>> = Mutex::new(Vec::new());
    &JOBS
}

fn output() -> &'static audio::Output {
    static OUT: OnceLock<audio::Output> = OnceLock::new();
    OUT.get_or_init(audio::Output::start)
}

#[derive(Clone)]
struct Studio {
    recordings: Vec<Recording>,
    selected: Option<String>,
    playhead: f64,
    playing: bool,
    speed: f64,
    follow: bool,
    zoom_ms: Option<f64>,
    origin: f64,
    speaker: Option<String>,
    picked: Option<usize>,
    pane: Pane,
    screen: Screen,
    query: String,
    concept: Option<String>,
    whisper: String,
    diarize: String,
    token: String,
    token_set: bool,
    plugins: PluginSettings,
    laya_status: String,
    bonsai_status: String,
    hits: Vec<FallacyHit>,
    profiles: Vec<Profile>,
    profile_speaker: Option<String>,
    note: Option<String>,
    toast: Option<String>,
    busy: bool,
    editing: u32,
    peaks_asked: Vec<String>,
    listed: Option<usize>,
    width: f64,
    height: f64,
    last_tick: Instant,
    capturing: bool,
    capture_ms: u64,
    shelf: Vec<Row>,
    shelf_busy: Option<String>,
}

impl Studio {
    fn boot() -> Self {
        let models = config::load();
        let plugins = config::load_plugins();
        let recordings = library::load_library();
        let selected = recordings.first().map(|recording| recording.id.clone());
        let hits = selected
            .as_ref()
            .and_then(|id| recordings.iter().find(|recording| &recording.id == id))
            .map(|recording| plugins::read_hits(&recording.dir))
            .unwrap_or_default();
        let profiles = plugins::read_profiles();
        let profile_speaker = profiles.first().map(|profile| profile.speaker.clone());
        let mut studio = Self {
            recordings,
            selected: None,
            playhead: 0.0,
            playing: false,
            speed: 1.0,
            follow: true,
            zoom_ms: Some(90_000.0),
            origin: 0.0,
            speaker: None,
            picked: None,
            pane: Pane::Cue,
            screen: Screen::Session,
            query: String::new(),
            concept: None,
            whisper: models.whisper_path,
            diarize: models.diarization_id,
            token: String::new(),
            token_set: models.token_set,
            laya_status: plugins::laya_status(&plugins.laya_path),
            bonsai_status: plugins::bonsai_status(&plugins.bonsai_path),
            plugins,
            hits,
            profiles,
            profile_speaker,
            note: None,
            toast: None,
            busy: false,
            editing: 0,
            peaks_asked: Vec::new(),
            listed: None,
            width: 1520.0,
            height: 940.0,
            last_tick: Instant::now(),
            capturing: false,
            capture_ms: 0,
            shelf: shelf::list(),
            shelf_busy: None,
        };
        if let Some(id) = selected {
            studio.choose(&id);
        }
        studio
    }

    fn fit(&self) -> Fit {
        fit_for(self.width, self.height)
    }

    fn current(&self) -> Option<&Recording> {
        let id = self.selected.as_ref()?;
        self.recordings.iter().find(|recording| &recording.id == id)
    }

    fn duration(&self) -> f64 {
        self.current()
            .map(|recording| recording.duration_ms as f64)
            .unwrap_or(0.0)
    }

    fn span(&self) -> f64 {
        let duration = self.duration().max(1.0);
        self.zoom_ms
            .map(|ms| ms.min(duration))
            .unwrap_or(duration)
            .max(1.0)
    }

    fn visible(&self) -> Vec<usize> {
        let needle = self.query.trim().to_lowercase();
        self.recordings
            .iter()
            .enumerate()
            .filter(|(_, recording)| {
                needle.is_empty()
                    || recording.title.to_lowercase().contains(&needle)
                    || recording.detail.to_lowercase().contains(&needle)
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn cue_at(&self, time: f64) -> Option<usize> {
        let cues = &self.current()?.cues;
        let ms = time.max(0.0) as u64;
        cues.iter()
            .enumerate()
            .rev()
            .find(|(_, cue)| cue.start_ms <= ms && ms < cue.end_ms)
            .map(|(index, _)| index)
    }

    fn choose(&mut self, id: &str) {
        self.selected = Some(id.to_string());
        self.playing = false;
        output().stop();
        self.picked = None;
        self.speaker = None;
        self.screen = Screen::Session;
        self.concept = None;
        self.origin = 0.0;
        self.playhead = self
            .current()
            .and_then(|recording| recording.cues.first().map(|cue| cue.start_ms as f64))
            .unwrap_or(0.0);
        self.hits = self
            .current()
            .map(|recording| plugins::read_hits(&recording.dir))
            .unwrap_or_default();
    }

    fn seek(&mut self, ms: f64) {
        self.playhead = ms.clamp(0.0, self.duration());
        self.reveal(self.playhead);
        if self.playing {
            self.sync_audio(true);
        }
    }

    fn seek_cue(&mut self, index: usize) {
        let Some(start) = self
            .current()
            .and_then(|recording| recording.cues.get(index).map(|cue| cue.start_ms as f64))
        else {
            return;
        };
        self.picked = Some(index);
        self.seek(start + 8.0);
    }

    fn step_cue(&mut self, delta: isize) {
        let Some(len) = self.current().map(|recording| recording.cues.len()) else {
            return;
        };
        if len == 0 {
            return;
        }
        let current = self
            .picked
            .or_else(|| self.cue_at(self.playhead))
            .unwrap_or(0);
        let next = (current as isize + delta).clamp(0, len as isize - 1) as usize;
        self.seek_cue(next);
    }

    fn step_recording(&mut self, delta: isize) {
        let ids: Vec<String> = self
            .visible()
            .into_iter()
            .map(|index| self.recordings[index].id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        let pos = self
            .selected
            .as_ref()
            .and_then(|id| ids.iter().position(|item| item == id))
            .unwrap_or(0);
        let next = (pos as isize + delta).clamp(0, ids.len() as isize - 1) as usize;
        self.choose(&ids[next]);
    }

    fn set_zoom(&mut self, zoom: Option<f64>) {
        self.zoom_ms = zoom;
        self.reveal(self.playhead);
    }

    fn scale_width(&self) -> f64 {
        let gutter = if matches!(self.fit(), Fit::Phone | Fit::Watch) {
            0.0
        } else {
            92.0
        };
        let chrome = match self.fit() {
            Fit::Desk => 620.0,
            Fit::Tablet if self.width < 980.0 => 228.0,
            Fit::Tablet => 520.0,
            Fit::Phone => 24.0,
            Fit::Watch => 16.0,
        };
        (self.width - chrome - gutter).max(80.0)
    }

    fn on_timeline_wheel(&mut self, dx: f64, dy: f64, pinch: bool, pointer_x: f64) {
        let width = self.scale_width();
        let fraction = (pointer_x / width).clamp(0.0, 1.0);
        let anchor = self.origin + fraction * self.span();
        if gesture_zooms(dx, dy, pinch) {
            let (zoom, origin) = zoom_window(
                self.origin,
                self.span(),
                self.duration().max(1.0),
                anchor,
                zoom_factor(dy),
            );
            self.zoom_ms = zoom;
            self.origin = origin;
        } else {
            self.origin = panned_origin(self.origin, self.span(), self.duration(), dx, width);
        }
        self.follow = false;
    }

    fn follow_list(&mut self) {
        let cue = self.cue_at(self.playhead);
        if cue == self.listed {
            return;
        }
        self.listed = cue;
        if let Some(index) = cue {
            dioxus::document::eval(&format!(
                "document.getElementById('cue-{index}')?.scrollIntoView({{block:'nearest'}});"
            ));
        }
    }

    fn reveal(&mut self, ms: f64) {
        let span = self.span();
        let duration = self.duration();
        if span >= duration {
            self.origin = 0.0;
            return;
        }
        let max_origin = (duration - span).max(0.0);
        if ms < self.origin || ms > self.origin + span {
            self.origin = (ms - span * 0.28).clamp(0.0, max_origin);
        } else {
            self.origin = self.origin.clamp(0.0, max_origin);
        }
    }

    fn toggle_play(&mut self) {
        if self.editing > 0 || self.duration() <= 0.0 {
            return;
        }
        if !self.playing && self.playhead >= self.duration() {
            self.playhead = 0.0;
            self.origin = 0.0;
        }
        self.playing = !self.playing;
        self.last_tick = Instant::now();
        self.sync_audio(true);
    }

    fn set_speed(&mut self, speed: f64) {
        self.speed = speed;
        if self.playing {
            self.sync_audio(true);
        }
    }

    fn sync_audio(&mut self, seek: bool) {
        let Some(path) = self
            .current()
            .and_then(|recording| recording.source.clone())
        else {
            output().stop();
            if self.playing {
                let note = "This recording has no audio file.".to_string();
                self.toast = Some(note.clone());
                self.note = Some(note);
            }
            return;
        };
        if self.playing {
            self.note = None;
        }
        output().cue(
            &path,
            self.playhead.max(0.0) as u64,
            self.speed as f32,
            self.playing,
            seek,
        );
    }

    fn set_size(&mut self, width: f64, height: f64) {
        self.width = width;
        self.height = height;
    }

    fn tick_clock(&mut self) {
        if let Some(err) = intake::poll_failure() {
            self.capturing = false;
            self.capture_ms = 0;
            self.toast = Some(err);
        }
        self.capturing = intake::is_live() || intake::stopping();
        if let Some(elapsed) = intake::elapsed_ms() {
            self.capture_ms = elapsed;
        }
        if let Some(err) = output().take_error() {
            self.note = Some(err.clone());
            self.toast = Some(err);
        } else if output().ready() && !output().failed() {
            self.note = None;
        }
        if !self.playing {
            return;
        }
        let duration = self.duration();
        let has_audio = self
            .current()
            .and_then(|recording| recording.source.as_ref())
            .is_some();
        if has_audio && !output().failed() {
            if output().ended() {
                self.playing = false;
                self.playhead = duration;
                return;
            }
            self.playhead = (output().position_ms() as f64).min(duration);
        } else {
            let now = Instant::now();
            let dt = now
                .saturating_duration_since(self.last_tick)
                .as_secs_f64()
                .min(0.1);
            self.last_tick = now;
            self.playhead = (self.playhead + dt * 1000.0 * self.speed).min(duration);
            if self.playhead >= duration {
                self.playing = false;
                return;
            }
        }
        if self.follow {
            self.reveal(self.playhead);
        }
    }

    fn drain_jobs(&mut self) {
        let pending = jobs()
            .lock()
            .map(|mut jobs| std::mem::take(&mut *jobs))
            .unwrap_or_default();
        for job in pending {
            match job {
                Done::Fallacies(Ok((summary, hits))) => {
                    self.busy = false;
                    self.note = Some(summary);
                    self.hits = hits;
                    self.reload_keep();
                }
                Done::Fallacies(Err(err)) => {
                    self.busy = false;
                    self.toast = Some(err.clone());
                    self.note = Some(err);
                }
                Done::Profiles(Ok((summary, profiles))) => {
                    self.busy = false;
                    self.note = Some(summary);
                    self.profile_speaker = self
                        .profile_speaker
                        .take()
                        .filter(|speaker| {
                            profiles.iter().any(|profile| &profile.speaker == speaker)
                        })
                        .or_else(|| profiles.first().map(|profile| profile.speaker.clone()));
                    self.profiles = profiles;
                    self.reload_keep();
                }
                Done::Profiles(Err(err)) => {
                    self.busy = false;
                    self.toast = Some(err.clone());
                    self.note = Some(err);
                }
                Done::Transcribe(message) => {
                    self.busy = false;
                    self.toast = Some(message);
                    self.reload_keep();
                }
                Done::Import(Ok(id)) => {
                    self.reload_keep();
                    self.choose(&id);
                    self.screen = Screen::Session;
                    self.toast = Some("Captions imported.".into());
                }
                Done::Import(Err(err)) => self.toast = Some(err),
                Done::Audio(Ok(id)) => {
                    self.reload_keep();
                    self.choose(&id);
                    self.screen = Screen::Session;
                    self.toast = Some("Audio imported.".into());
                }
                Done::Audio(Err(err)) => self.toast = Some(err),
                Done::Recorded(Ok(id)) => {
                    self.capturing = false;
                    self.reload_keep();
                    self.choose(&id);
                    self.screen = Screen::Session;
                    self.toast = Some("Recording saved.".into());
                }
                Done::Recorded(Err(err)) => {
                    self.capturing = false;
                    self.toast = Some(err);
                }
                Done::Shelf(result) => {
                    self.shelf_busy = None;
                    self.shelf = shelf::list();
                    self.toast = Some(match result {
                        Ok(message) => message,
                        Err(err) => err,
                    });
                }
                Done::Peaks { id, peaks } => {
                    if let Some(recording) = self
                        .recordings
                        .iter_mut()
                        .find(|recording| recording.id == id)
                    {
                        recording.peaks = peaks;
                    }
                }
            }
        }
    }

    fn reload_keep(&mut self) {
        let selected = self.selected.clone();
        self.recordings = library::load_library();
        if let Some(id) = selected {
            if self.recordings.iter().any(|recording| recording.id == id) {
                self.selected = Some(id);
                return;
            }
        }
        self.selected = self
            .recordings
            .first()
            .map(|recording| recording.id.clone());
    }

    fn save(&mut self, clear_token: bool) {
        match config::save_studio(&self.whisper, &self.diarize, &self.token, &self.plugins) {
            Ok(()) => {
                self.toast = Some("Saved config.yaml".into());
                if clear_token {
                    self.token.clear();
                }
                self.token_set = config::load().token_set;
                self.laya_status = plugins::laya_status(&self.plugins.laya_path);
                self.bonsai_status = plugins::bonsai_status(&self.plugins.bonsai_path);
            }
            Err(err) => self.toast = Some(err),
        }
    }

    fn toggle_plugin(&mut self, dsm: bool) {
        if dsm {
            self.plugins.dsm = !self.plugins.dsm;
            if !self.plugins.dsm && self.pane == Pane::Profile {
                self.pane = Pane::Cue;
            }
        } else {
            self.plugins.fallacies = !self.plugins.fallacies;
            if !self.plugins.fallacies && self.pane == Pane::Fallacies {
                self.pane = Pane::Cue;
            }
        }
        self.save(false);
    }

    fn run_fallacies(&mut self) {
        if !self.plugins.fallacies {
            self.toast = Some("Fallacies plugin is off.".into());
            return;
        }
        let Some(recording) = self.current().cloned() else {
            self.toast = Some("Open a recording first.".into());
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.toast = Some("Reading the session with Laya…".into());
        let settings = self.plugins.clone();
        std::thread::spawn(move || {
            let result = plugins::analyze_fallacies_live(
                &recording,
                settings.fallacies,
                &settings.laya_path,
                &settings.laya_command,
            )
            .map(|(note, hits)| (note.summary, hits));
            if let Ok(mut jobs) = jobs().lock() {
                jobs.push(Done::Fallacies(result));
            }
        });
    }

    fn run_profiles(&mut self) {
        if !self.plugins.dsm {
            self.toast = Some("DSM-5 plugin is off.".into());
            return;
        }
        if self.busy {
            return;
        }
        self.busy = true;
        self.toast = Some("Building evidence profiles with Laya…".into());
        let recordings = self.recordings.clone();
        let settings = self.plugins.clone();
        std::thread::spawn(move || {
            let result = plugins::analyze_profiles_live(
                &recordings,
                settings.dsm,
                &settings.laya_path,
                &settings.laya_command,
                &settings.bonsai_path,
                &settings.bonsai_endpoint,
            )
            .map(|(note, profiles)| (note.summary, profiles));
            if let Ok(mut jobs) = jobs().lock() {
                jobs.push(Done::Profiles(result));
            }
        });
    }

    fn import_srt(&mut self) {
        std::thread::spawn(|| {
            let chosen = rfd::FileDialog::new()
                .add_filter("SubRip", &["srt"])
                .pick_file();
            let result = match chosen {
                Some(path) => library::import_srt(&path),
                None => return,
            };
            if let Ok(mut jobs) = jobs().lock() {
                jobs.push(Done::Import(result));
            }
        });
    }

    fn import_audio(&mut self) {
        std::thread::spawn(|| {
            let chosen = rfd::FileDialog::new()
                .add_filter("Audio", &["wav", "mp3", "m4a", "flac", "ogg", "aac", "mp4"])
                .pick_file();
            let result = match chosen {
                Some(path) => intake::import_audio(&path),
                None => return,
            };
            if let Ok(mut jobs) = jobs().lock() {
                jobs.push(Done::Audio(result));
            }
        });
    }

    fn toggle_capture(&mut self) {
        if intake::is_live() || intake::stopping() {
            if intake::stopping() {
                return;
            }
            intake::request_stop();
            self.toast = Some("Saving the recording…".into());
            std::thread::spawn(|| {
                let result = intake::stop_take();
                if let Ok(mut jobs) = jobs().lock() {
                    jobs.push(Done::Recorded(result));
                }
            });
            return;
        }
        match intake::start_take() {
            Ok(()) => {
                self.capturing = true;
                self.capture_ms = 0;
                self.toast = Some("Recording. Press Stop when the take is done.".into());
            }
            Err(err) => self.toast = Some(err),
        }
    }

    fn download_model(&mut self, id: String) {
        if self.shelf_busy.is_some() {
            return;
        }
        self.shelf_busy = Some(id.clone());
        self.toast = Some("Downloading…".into());
        std::thread::spawn(move || {
            let result = shelf::download(&id);
            if let Ok(mut jobs) = jobs().lock() {
                jobs.push(Done::Shelf(result));
            }
        });
    }

    fn use_model(&mut self, id: String) {
        let choice = match shelf::choice(&id) {
            Ok(choice) => choice,
            Err(err) => {
                self.toast = Some(err);
                return;
            }
        };
        if let Err(err) = shelf::mark(&id) {
            self.toast = Some(err);
            return;
        }
        match choice {
            shelf::Choice::Whisper(path) => {
                self.whisper = path;
                self.save(false);
                self.toast = Some("Whisper is the transcription model.".into());
            }
            shelf::Choice::CliOnly { name, engine } => {
                self.toast = Some(format!(
                    "{name} is selected for the Rust CLI ({engine}). This studio transcribes with Whisper."
                ));
            }
        }
        self.shelf = shelf::list();
    }

    fn transcribe(&mut self) {
        let Some(source) = self
            .current()
            .and_then(|recording| recording.source.clone())
        else {
            self.toast = Some("This recording has no audio file.".into());
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.toast = Some("Transcribing on this machine…".into());
        let root = library::repo_root();
        std::thread::spawn(move || {
            let result = std::process::Command::new("python3")
                .args(["-m", "socioscope", "transcribe", &source.to_string_lossy()])
                .current_dir(root)
                .output();
            let message = match result {
                Ok(output) if output.status.success() => "Transcription finished.".into(),
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let text = if stderr.trim().is_empty() {
                        stdout
                    } else {
                        stderr
                    };
                    text.lines()
                        .rev()
                        .find(|line| !line.trim().is_empty())
                        .unwrap_or("Transcription failed.")
                        .to_string()
                }
                Err(err) => err.to_string(),
            };
            if let Ok(mut jobs) = jobs().lock() {
                jobs.push(Done::Transcribe(message));
            }
        });
    }

    fn kick_peaks(&mut self) {
        let Some(recording) = self.current() else {
            return;
        };
        if !recording.peaks.is_empty()
            || self.peaks_asked.iter().any(|asked| asked == &recording.id)
        {
            return;
        }
        let Some(source) = recording.source.clone() else {
            return;
        };
        let id = recording.id.clone();
        self.peaks_asked.push(id.clone());
        std::thread::spawn(move || {
            let peaks = library::waveform(&source, 960);
            if let Ok(mut jobs) = jobs().lock() {
                jobs.push(Done::Peaks { id, peaks });
            }
        });
    }
}

fn on_key(mut state: Signal<Studio>, event: Event<KeyboardData>) {
    if state.read().editing > 0 {
        return;
    }
    let name = format!("{:?}", event.code());
    match name.as_str() {
        "Space" => {
            event.prevent_default();
            state.write().toggle_play();
        }
        "ArrowLeft" => state.write().step_cue(-1),
        "ArrowRight" => state.write().step_cue(1),
        "ArrowUp" => state.write().step_recording(-1),
        "ArrowDown" => state.write().step_recording(1),
        _ => {}
    }
}

#[allow(non_snake_case)]
pub fn App() -> Element {
    let mut state = use_signal(Studio::boot);
    use_hook(move || {
        spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let desktop = dioxus::desktop::window();
                let size = desktop.inner_size();
                let scale = desktop.scale_factor().max(0.1);
                let mut studio = state.write();
                studio.set_size(size.width as f64 / scale, size.height as f64 / scale);
                studio.tick_clock();
                studio.drain_jobs();
                studio.kick_peaks();
                studio.follow_list();
            }
        });
    });
    let capturing = state.read().capturing;
    let capture_clock = srt::clock(state.read().capture_ms);
    let fit = state.read().fit();
    let models = state.read().screen == Screen::Models;
    let narrow_tablet = state.read().width < 980.0;
    let class = match (fit, models) {
        (Fit::Desk, true) => "app desk models",
        (Fit::Desk, false) => "app desk",
        (Fit::Tablet, true) => "app tablet models",
        (Fit::Tablet, false) if narrow_tablet => "app tablet stacked",
        (Fit::Tablet, false) => "app tablet",
        (Fit::Phone, _) => "app phone",
        (Fit::Watch, _) => "app watch",
    };
    rsx! {
        style { {STYLE} }
        div {
            id: "studio",
            class: "{class}",
            tabindex: "0",
            onmounted: move |_| {
                spawn(async move {
                    dioxus::document::eval("document.getElementById('studio')?.focus();");
                });
            },
            onkeydown: move |event| on_key(state, event),
            match fit {
                Fit::Watch => rsx! { {watch(state)} },
                Fit::Phone => rsx! { {phone(state)} },
                _ => rsx! { {columns(state)} },
            }
            if capturing {
                div { class: "capture",
                    span { class: "dot" }
                    span { "Recording {capture_clock}" }
                    button { class: "record slim", onclick: move |_| state.write().toggle_capture(), "Stop" }
                }
            }
        }
    }
}

fn columns(state: Signal<Studio>) -> Element {
    let width = state.read().width;
    let stacked = state.read().fit() == Fit::Tablet && width < 980.0;
    let models = state.read().screen == Screen::Models;
    rsx! {
        {sidebar(state)}
        if models {
            {models_page(state)}
        } else if stacked && state.read().screen == Screen::Inspect {
            {inspector(state, true)}
        } else {
            {stage(state, stacked)}
        }
        if !stacked && !models {
            {inspector(state, false)}
        }
    }
}

fn sidebar(mut state: Signal<Studio>) -> Element {
    let studio = state.read().clone();
    let query = studio.query.clone();
    let rows: Vec<_> = studio
        .visible()
        .into_iter()
        .filter_map(|index| studio.recordings.get(index).cloned())
        .map(|recording| {
            let on = studio.selected.as_deref() == Some(recording.id.as_str());
            let (fast, short, overlap) = srt::review_counts(&recording.cues);
            let review = fast + short + overlap;
            let meta = if recording.cues.is_empty() {
                if recording.source.is_some() {
                    "Audio, no captions yet".to_string()
                } else {
                    "No audio yet".to_string()
                }
            } else {
                format!("{} cues · {review} to review", recording.cues.len())
            };
            (
                recording.id,
                recording.title,
                meta,
                clock_short(recording.duration_ms),
                on,
            )
        })
        .collect();
    let toast = studio.toast.clone();
    let record_label = if studio.capturing {
        format!("Stop {}", srt::clock(studio.capture_ms))
    } else {
        "Record".to_string()
    };
    rsx! {
        aside { class: "sidebar",
            div { class: "brand",
                b { "Socioscope" }
                span { "CAPTION STUDIO" }
            }
            div { padding: "0 12px 8px",
                input {
                    class: "search",
                    placeholder: "Search recordings",
                    value: "{query}",
                    onfocus: move |_| state.write().editing += 1,
                    onblur: move |_| {
                        let mut studio = state.write();
                        studio.editing = studio.editing.saturating_sub(1);
                    },
                    oninput: move |event| state.write().query = event.value(),
                }
            }
            div { class: "label", padding: "4px 16px", "LIBRARY" }
            div { class: "library",
                for (id, title, meta, time, on) in rows {
                    button {
                        class: if on { "session on" } else { "session" },
                        key: "{id}",
                        onclick: move |_| state.write().choose(&id),
                        span { class: "title", "{title}" }
                        span { class: "meta", "{meta}  {time}" }
                    }
                }
            }
            div { class: "footer",
                button { class: "textbtn", onclick: move |_| state.write().screen = Screen::Models, "Models" }
                button { class: "textbtn", onclick: move |_| state.write().import_srt(), "Import SRT" }
                button { class: "textbtn", onclick: move |_| state.write().import_audio(), "Import audio" }
                button {
                    class: "record",
                    onclick: move |_| state.write().toggle_capture(),
                    "{record_label}"
                }
                if let Some(toast) = toast {
                    div { class: "toast", "{toast}" }
                }
            }
        }
    }
}

fn stage(mut state: Signal<Studio>, stacked: bool) -> Element {
    let Some(recording) = state.read().current().cloned() else {
        return rsx! { main { class: "stage", div { class: "monitor", "Import an SRT, import an audio file, or record a take." } } };
    };
    let playhead = state.read().playhead;
    let duration = recording.duration_ms as f64;
    let span = state.read().span();
    let origin = view_origin(state.read().origin, span, duration);
    let window_end = origin + span;
    let scrub = playhead.clamp(origin, window_end);
    let playing = state.read().playing;
    let speed = state.read().speed;
    let follow = state.read().follow;
    let zoom = state.read().zoom_ms;
    let speaker = state.read().speaker.clone();
    let active = state.read().cue_at(playhead);
    let picked = state.read().picked;
    let note = state.read().note.clone();
    let (fast, short, overlap) = srt::review_counts(&recording.cues);
    let mut review = format!("{} cues", recording.cues.len());
    if fast > 0 {
        review.push_str(&format!(" · {fast} over reading speed"));
    }
    if short > 0 {
        review.push_str(&format!(" · {short} under a second"));
    }
    if overlap > 0 {
        review.push_str(&format!(" · {overlap} overlapping"));
    }
    let shown = active.or(picked).or_else(|| {
        recording
            .cues
            .iter()
            .position(|cue| cue.start_ms as f64 > playhead)
    });
    let (who, line, wait) = if recording.cues.is_empty() {
        (
            String::new(),
            String::new(),
            "No captions yet. The waveform is the take.".into(),
        )
    } else {
        monitor_copy(&recording, shown, playhead)
    };
    let bars = waveform_bars(&recording.peaks, origin, span, duration, 120);
    let speakers: Vec<String> = {
        let mut names = Vec::new();
        for cue in &recording.cues {
            if let Some(name) = &cue.speaker {
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        names
    };
    let slim = state.read().fit() == Fit::Phone;
    let marks = ruler_marks(origin, span);
    let track_names: Vec<String> = {
        let mut names = Vec::new();
        for cue in &recording.cues {
            let name = cue.speaker.clone().unwrap_or_default();
            if speaker.as_ref().is_some_and(|chosen| chosen != &name) {
                continue;
            }
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    };
    let tracks: Vec<(String, Vec<(usize, u64, u64, String, Assessment, bool)>)> = track_names
        .iter()
        .map(|name| {
            let spans = recording
                .cues
                .iter()
                .enumerate()
                .filter_map(|(index, cue)| {
                    let cue_name = cue.speaker.clone().unwrap_or_default();
                    if &cue_name != name {
                        return None;
                    }
                    let end = cue_drawn_end(&recording.cues, index);
                    if (end as f64) <= origin || (cue.start_ms as f64) >= origin + span {
                        return None;
                    }
                    Some((
                        index,
                        cue.start_ms,
                        end,
                        cue_name,
                        srt::assess(&recording.cues, index),
                        active == Some(index),
                    ))
                })
                .collect();
            (name.clone(), spans)
        })
        .collect();
    let rows: Vec<_> = recording
        .cues
        .iter()
        .enumerate()
        .filter(|(_, cue)| {
            speaker
                .as_ref()
                .is_none_or(|name| cue.speaker.as_deref() == Some(name.as_str()))
        })
        .map(|(index, cue)| {
            (
                index,
                cue.start_ms,
                cue.speaker.clone().unwrap_or_default(),
                cue.text.clone(),
                active == Some(index) || (active.is_none() && picked == Some(index)),
            )
        })
        .collect();
    rsx! {
        main { class: if slim { "stage slim" } else { "stage" },
            if stacked {
                {switcher(state)}
            }
            div { class: "head",
                h1 { "{recording.title}" }
                p { "{recording.detail}" }
                div { class: "review", "{review}" }
            }
            div { class: "monitor",
                if !who.is_empty() {
                    div { class: "who", style: "color: {theme::speaker_color(&who)}", "{who}" }
                }
                if line.is_empty() {
                    div { class: "wait", "{wait}" }
                } else {
                    div { class: "line", "{line}" }
                }
            }
            div { class: "timeline",
                div {
                    class: "scale",
                    onwheel: move |event| {
                        event.prevent_default();
                        let delta = event.delta().strip_units();
                        let point = event.element_coordinates();
                        state.write().on_timeline_wheel(
                            delta.x,
                            delta.y,
                            event.modifiers().ctrl(),
                            point.x,
                        );
                    },
                    div { class: "ruler",
                        for (left, label) in marks {
                            span {
                                class: if left < 4.0 { "tick edge" } else { "tick" },
                                style: "left: {left}%;",
                                "{label}"
                            }
                        }
                    }
                    for (name, spans) in tracks {
                        div { class: "track", key: "{name}",
                            div { class: "name", style: "color: {theme::speaker_color(&name)}", "{name}" }
                            div { class: "lane",
                                for (index, start, end, speaker_name, note, current) in spans {
                                    {cue_block(state, index, start, end, speaker_name, note, origin, span, current)}
                                }
                            }
                        }
                    }
                div { class: "wave",
                    for (index, height) in bars.into_iter().enumerate() {
                        {
                            let hot = {
                                let center = origin + span * (index as f64 + 0.5) / 120.0;
                                (center - playhead).abs() < span / 120.0
                            };
                            rsx! {
                                i {
                                    key: "{index}",
                                    class: if hot { "hot" } else { "" },
                                    style: "height: {height}%;",
                                }
                            }
                        }
                    }
                }
                div { class: "playhead", style: "left: {playhead_pct(playhead, origin, span)}%;" }
                input {
                    class: "scrub",
                    r#type: "range",
                    min: "{origin}",
                    max: "{window_end}",
                    step: "20",
                    value: "{scrub}",
                    oninput: move |event| {
                        if let Ok(ms) = event.value().parse::<f64>() {
                            state.write().seek(ms);
                        }
                    },
                }
                }
            }
            div { class: "transport",
                button { class: "chip", onclick: move |_| state.write().step_cue(-1), "Prev" }
                button { class: "primary", width: "auto", padding: "0 16px", onclick: move |_| state.write().toggle_play(), if playing { "Pause" } else { "Play" } }
                button { class: "chip", onclick: move |_| state.write().step_cue(1), "Next" }
                span { class: "clock", "{srt::transport_clock(playhead)}" }
                span { class: "clock faint", "/  {srt::transport_clock(duration)}" }
                if let Some(note) = note {
                    span { class: "note", "{note}" }
                }
                if !slim {
                    {speed_chip(state, "0.8×", 0.8, speed)}
                    {speed_chip(state, "1×", 1.0, speed)}
                    {speed_chip(state, "1.25×", 1.25, speed)}
                    {speed_chip(state, "1.5×", 1.5, speed)}
                    button { class: if follow { "chip on" } else { "chip" }, onclick: move |_| { let on = state.read().follow; state.write().follow = !on; }, "Follow" }
                    {zoom_chip(state, "30s", Some(30_000.0), zoom)}
                    {zoom_chip(state, "90s", Some(90_000.0), zoom)}
                    {zoom_chip(state, "3m", Some(180_000.0), zoom)}
                    {zoom_chip(state, "All", None, zoom)}
                }
            }
            div { class: "chips",
                button {
                    class: if speaker.is_none() { "chip on" } else { "chip" },
                    onclick: move |_| state.write().speaker = None,
                    "All"
                }
                for name in speakers {
                    {
                        let selected = speaker.as_deref() == Some(name.as_str());
                        let label = name.clone();
                        rsx! {
                            button {
                                key: "{name}",
                                class: if selected { "chip on" } else { "chip" },
                                style: "color: {theme::speaker_color(&name)}",
                                onclick: move |_| state.write().speaker = Some(label.clone()),
                                "{name}"
                            }
                        }
                    }
                }
            }
            div { class: "sheet",
                for (index, start, name, text, on) in rows {
                    {cue_row(state, index, start, name, text, on)}
                }
            }
        }
    }
}

fn cue_drawn_end(cues: &[srt::Cue], index: usize) -> u64 {
    let cue = &cues[index];
    let name = cue.speaker.as_deref().unwrap_or("");
    cues.iter()
        .skip(index + 1)
        .find(|next| next.speaker.as_deref().unwrap_or("") == name)
        .map(|next| {
            if next.start_ms < cue.end_ms {
                next.start_ms.max(cue.start_ms)
            } else {
                cue.end_ms
            }
        })
        .unwrap_or(cue.end_ms)
}

fn cue_block(
    mut state: Signal<Studio>,
    index: usize,
    start: u64,
    end: u64,
    speaker: String,
    note: Assessment,
    origin: f64,
    span: f64,
    current: bool,
) -> Element {
    let (left, width) = span_box(start, end, origin, span);
    let warn = note.fast || note.short;
    let color = if warn {
        "#e07a5f"
    } else {
        theme::speaker_color(&speaker)
    };
    let class = if current { "span-block on" } else { "span-block" };
    rsx! {
        div {
            class: "{class}",
            style: "left: {left}%; width: {width}%; background: {color};",
            onclick: move |event| {
                event.stop_propagation();
                state.write().seek_cue(index);
            },
        }
    }
}

fn span_box(start: u64, end: u64, origin: f64, span: f64) -> (f64, f64) {
    let span = span.max(1.0);
    let visible_start = (start as f64).max(origin);
    let visible_end = (end as f64).max(visible_start).min(origin + span);
    let left = ((visible_start - origin) / span * 100.0).clamp(0.0, 100.0);
    let right = ((visible_end - origin) / span * 100.0).clamp(left, 100.0);
    (left, right - left)
}

fn gesture_zooms(dx: f64, dy: f64, pinch: bool) -> bool {
    pinch || dx.abs() < dy.abs()
}

fn zoom_factor(delta_y: f64) -> f64 {
    (1.0 + delta_y * 0.0015).clamp(0.55, 1.8)
}

fn zoom_window(origin: f64, span: f64, duration: f64, anchor: f64, factor: f64) -> (Option<f64>, f64) {
    let new_span = (span * factor).clamp(2_000.0, duration.max(2_000.0));
    if new_span >= duration - 1.0 {
        return (None, 0.0);
    }
    let fraction = if span > 1.0 {
        ((anchor - origin) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let max_origin = (duration - new_span).max(0.0);
    let origin = (anchor - fraction * new_span).clamp(0.0, max_origin);
    (Some(new_span), origin)
}

fn panned_origin(origin: f64, span: f64, duration: f64, delta_px: f64, width: f64) -> f64 {
    let max_origin = (duration - span).max(0.0);
    let ms = delta_px / width.max(1.0) * span;
    (origin + ms).clamp(0.0, max_origin)
}

fn ruler_marks(origin: f64, span: f64) -> Vec<(f64, String)> {
    let step = if span <= 35_000.0 {
        5_000.0
    } else if span <= 100_000.0 {
        15_000.0
    } else if span <= 200_000.0 {
        30_000.0
    } else {
        (span / 4.0).max(1.0)
    };
    let mut tick = (origin / step).ceil() * step;
    let mut marks = Vec::new();
    while tick < origin + span - step * 0.2 && marks.len() < 8 {
        marks.push(((tick - origin) / span * 100.0, srt::clock(tick as u64)));
        tick += step;
    }
    marks
}

fn cue_row(
    mut state: Signal<Studio>,
    index: usize,
    start: u64,
    speaker: String,
    text: String,
    on: bool,
) -> Element {
    rsx! {
        button {
            class: if on { "row on" } else { "row" },
            id: "cue-{index}",
            onclick: move |_| state.write().seek_cue(index),
            span { class: "when", "{srt::clock(start)}" }
            span { class: "mark", style: "background: {theme::speaker_color(&speaker)};" }
            div { class: "said",
                if !speaker.is_empty() {
                    div { class: "who", style: "color: {theme::speaker_color(&speaker)}", "{speaker}" }
                }
                "{text}"
            }
        }
    }
}

fn speed_chip(mut state: Signal<Studio>, label: &'static str, value: f64, current: f64) -> Element {
    rsx! {
        button {
            class: if (current - value).abs() < 0.01 { "chip on" } else { "chip" },
            onclick: move |_| state.write().set_speed(value),
            "{label}"
        }
    }
}

fn zoom_chip(
    mut state: Signal<Studio>,
    label: &'static str,
    value: Option<f64>,
    current: Option<f64>,
) -> Element {
    rsx! {
        button {
            class: if current == value { "chip on" } else { "chip" },
            onclick: move |_| state.write().set_zoom(value),
            "{label}"
        }
    }
}

fn inspector(state: Signal<Studio>, stacked: bool) -> Element {
    let pane = state.read().pane;
    let fallacies = state.read().plugins.fallacies;
    let dsm = state.read().plugins.dsm;
    let open = match pane {
        Pane::Fallacies if !fallacies => Pane::Cue,
        Pane::Profile if !dsm => Pane::Cue,
        other => other,
    };
    rsx! {
        aside { class: "inspector",
            if stacked {
                {switcher(state)}
            }
            div { class: "tabs",
                {pane_tab(state, Pane::Cue, "Cue", open)}
                {pane_tab(state, Pane::File, "File", open)}
                {pane_tab(state, Pane::Package, "Package", open)}
                if fallacies { {pane_tab(state, Pane::Fallacies, "Fallacies", open)} }
                if dsm { {pane_tab(state, Pane::Profile, "Profile", open)} }
            }
            match open {
                Pane::Cue => rsx! { {cue_pane(state)} },
                Pane::File => rsx! { {file_pane(state)} },
                Pane::Package => rsx! { {package_pane(state)} },
                Pane::Fallacies => rsx! { {fallacy_pane(state)} },
                Pane::Profile => rsx! { {profile_pane(state)} },
            }
        }
    }
}

fn pane_tab(mut state: Signal<Studio>, pane: Pane, label: &'static str, open: Pane) -> Element {
    rsx! {
        button {
            class: if open == pane { "chip on" } else { "chip" },
            onclick: move |_| {
                state.write().pane = pane;
                state.write().screen = Screen::Inspect;
            },
            "{label}"
        }
    }
}

fn switcher(mut state: Signal<Studio>) -> Element {
    let screen = state.read().screen;
    rsx! {
        div { class: "switcher",
            button { class: if screen == Screen::Session { "chip on" } else { "chip" }, onclick: move |_| state.write().screen = Screen::Session, "Session" }
            button { class: if screen == Screen::Inspect { "chip on" } else { "chip" }, onclick: move |_| state.write().screen = Screen::Inspect, "Inspect" }
            button { class: if screen == Screen::Models { "chip on" } else { "chip" }, onclick: move |_| state.write().screen = Screen::Models, "Models" }
        }
    }
}

fn cue_pane(state: Signal<Studio>) -> Element {
    let Some(recording) = state.read().current().cloned() else {
        return rsx! { div { class: "pane", "Open a recording." } };
    };
    let playhead = state.read().playhead;
    let index = state
        .read()
        .picked
        .or_else(|| state.read().cue_at(playhead));
    let Some(index) = index else {
        return rsx! { div { class: "pane", "The cue inspector fills in when a caption is selected." } };
    };
    let Some(cue) = recording.cues.get(index).cloned() else {
        return rsx! { div { class: "pane", "The cue inspector fills in when a caption is selected." } };
    };
    let note = srt::assess(&recording.cues, index);
    let warnings = srt::warnings(&recording.cues, index);
    let fill = (note.cps / 30.0 * 100.0).clamp(0.0, 100.0);
    rsx! {
        div { class: "pane",
            div { class: "label", "CUE" }
            div { class: "pair", span { "In" } span { class: "mono", "{srt::srt_stamp(cue.start_ms)}" } }
            div { class: "pair", span { "Out" } span { class: "mono", "{srt::srt_stamp(cue.end_ms)}" } }
            div { class: "pair", span { "Duration" } span { class: "mono", "{cue.duration_ms() as f32 / 1000.0:.3}s" } }
            div { class: "pair", span { "Characters" } span { class: "mono", "{note.chars}" } }
            div { class: "pair", span { "Longest line" } span { class: "mono", "{note.max_line} / 42" } }
            div { class: "pair", span { "Gap before" } span { class: "mono", "{gap_label(note.gap_before_ms)}" } }
            div { class: "pair", span { "Gap after" } span { class: "mono", "{gap_label(note.gap_after_ms)}" } }
            div { class: "label", "READING SPEED" }
            div { class: "meter",
                i { style: "width: {fill}%;" }
                b { style: "left: 70%;" }
            }
            div { class: "pair faint", span { "0" } span { "21" } span { "{note.cps:.0} cps" } }
            div { class: "label", "NOTES" }
            if warnings.is_empty() {
                div { class: "muted", "Within the usual caption limits." }
            }
            for warning in warnings {
                div { class: "muted", "{warning}" }
            }
        }
    }
}

fn file_pane(mut state: Signal<Studio>) -> Element {
    let Some(recording) = state.read().current().cloned() else {
        return rsx! { div { class: "pane", "Open a recording." } };
    };
    let source = recording
        .source
        .as_ref()
        .map(|path| library::pretty_path(path))
        .unwrap_or_else(|| "No audio file".into());
    let srt = recording
        .srt_path
        .as_ref()
        .map(|path| library::pretty_path(path))
        .unwrap_or_else(|| "No caption file".into());
    rsx! {
        div { class: "pane",
            div { class: "label", "FILE" }
            div { class: "muted", "Audio" }
            div { class: "mono", "{source}" }
            div { class: "muted", "Captions" }
            div { class: "mono", "{srt}" }
            if recording.sample {
                div { class: "muted", "Sample session. The words were prepared for the studio." }
            }
            if recording.from_pipeline {
                div { class: "muted", "Captions came from the local transcriber." }
            }
            button { class: "textbtn", onclick: move |_| state.write().transcribe(), "Transcribe locally" }
        }
    }
}

fn package_pane(mut state: Signal<Studio>) -> Element {
    let Some(recording) = state.read().current().cloned() else {
        return rsx! { div { class: "pane", "Open a recording." } };
    };
    let bundle = &recording.bundle;
    if !bundle.packaged {
        return rsx! { div { class: "pane", "This session has no Open Knowledge Format package yet." } };
    }
    let selected = state
        .read()
        .concept
        .clone()
        .or_else(|| bundle.concepts.first().map(|concept| concept.id.clone()));
    let concept = bundle
        .concepts
        .iter()
        .find(|concept| Some(concept.id.as_str()) == selected.as_deref());
    rsx! {
        div { class: "pane",
            div { class: "label", "PACKAGE" }
            div { "{bundle.title}" }
            div { class: "muted", "OKF {bundle.version}" }
            div { class: "muted", "{bundle.description}" }
            for item in &bundle.concepts {
                {
                    let id = item.id.clone();
                    let on = selected.as_deref() == Some(item.id.as_str());
                    let title = if item.title.is_empty() { item.type_name.clone() } else { item.title.clone() };
                    rsx! {
                        button {
                            key: "{id}",
                            class: if on { "concept on" } else { "concept" },
                            onclick: move |_| state.write().concept = Some(id.clone()),
                            "{item.type_name} · {title}"
                        }
                    }
                }
            }
            if let Some(concept) = concept {
                div { class: "label", "{concept.status} · {concept.trust.label()}" }
                if !concept.description.is_empty() {
                    div { class: "muted", "{concept.description}" }
                }
                if !concept.resource.is_empty() {
                    div { class: "mono faint", "{concept.resource}" }
                }
                if !concept.tags.is_empty() {
                    div { class: "faint", "{concept.tags.join(\" · \")}" }
                }
                if !concept.generated_by.is_empty() {
                    div { class: "faint", "{concept.generated_by}" }
                }
                if !concept.verified_by.is_empty() {
                    div { class: "faint", "{concept.verified_by.join(\" · \")}" }
                }
                div { class: "body", "{concept.body}" }
            }
            div { class: "label", "ASSETS" }
            for asset in &bundle.assets {
                div { class: "mono faint", "{asset.name}  {asset.bytes} bytes" }
            }
        }
    }
}

fn fallacy_pane(mut state: Signal<Studio>) -> Element {
    let note = state
        .read()
        .note
        .clone()
        .unwrap_or_else(|| state.read().laya_status.clone());
    let hits = state.read().hits.clone();
    let busy = state.read().busy;
    rsx! {
        div { class: "pane",
            div { class: "label", "FALLACIES" }
            div { class: "muted", "Laya reads each turn in this session. A hit stays a draft until someone reviews it." }
            div { class: "mono faint", "{note}" }
            button { class: "textbtn", disabled: busy, onclick: move |_| state.write().run_fallacies(), "Run on this session" }
            if hits.is_empty() {
                div { class: "muted", "No fallacy findings for this session yet." }
            }
            for hit in hits {
                div {
                    key: "{hit.cue_index}-{hit.kind}",
                    div { class: "pair",
                        b { style: "color: #e07a5f", "{hit.kind}" }
                        span { class: "faint", "{hit.speaker}  {hit.noul * 100.0:.0}%" }
                    }
                    div { "{hit.quote}" }
                    div { class: "muted", "{hit.label}" }
                }
            }
        }
    }
}

fn profile_pane(mut state: Signal<Studio>) -> Element {
    let note = state
        .read()
        .note
        .clone()
        .unwrap_or_else(|| state.read().laya_status.clone());
    let profiles = state.read().profiles.clone();
    let chosen_name = state.read().profile_speaker.clone();
    let bonsai = state.read().bonsai_status.clone();
    let busy = state.read().busy;
    let chosen = profiles
        .iter()
        .find(|profile| chosen_name.as_deref() == Some(profile.speaker.as_str()))
        .or_else(|| profiles.first())
        .cloned();
    let correlation = chosen
        .as_ref()
        .map(|profile| {
            if profile.correlation.is_empty() {
                bonsai.clone()
            } else {
                profile.correlation.clone()
            }
        })
        .unwrap_or_default();
    rsx! {
        div { class: "pane",
            div { class: "label", "DSM-5" }
            div { class: "muted", "Laya scores evidence themes for each speaker label across the library. Bonsai can correlate those themes. This is not a diagnosis." }
            div { class: "mono faint", "{note}" }
            button { class: "textbtn", disabled: busy, onclick: move |_| state.write().run_profiles(), "Update profiles" }
            div { class: "chips", padding: "0",
                for profile in &profiles {
                    {
                        let speaker = profile.speaker.clone();
                        let on = chosen.as_ref().map(|item| item.speaker.as_str()) == Some(profile.speaker.as_str());
                        rsx! {
                            button {
                                key: "{profile.slug}",
                                class: if on { "chip on" } else { "chip" },
                                onclick: move |_| state.write().profile_speaker = Some(speaker.clone()),
                                "{speaker}"
                            }
                        }
                    }
                }
            }
            if let Some(profile) = chosen {
                b { "{profile.speaker}" }
                for theme in &profile.themes {
                    div { class: "pair",
                        span { "{theme.label}" }
                        span { class: "mono muted", "{theme.score:.2}" }
                    }
                }
                div { class: "label", "SESSIONS" }
                for session in &profile.sessions {
                    div { "{session.title}" }
                }
                div { class: "label", "CORRELATION" }
                div { class: "body", "{correlation}" }
            } else {
                div { class: "muted", "No profiles yet. Update profiles after Laya is on disk." }
            }
        }
    }
}

fn models_page(mut state: Signal<Studio>) -> Element {
    let whisper = state.read().whisper.clone();
    let diarize = state.read().diarize.clone();
    let token = state.read().token.clone();
    let token_line = if state.read().token_set {
        "A token is saved. Paste a new one to replace it."
    } else {
        "No token saved."
    };
    let whisper_status = config::whisper_status(&whisper);
    let laya = state.read().plugins.laya_path.clone();
    let laya_status = state.read().laya_status.clone();
    let bonsai = state.read().plugins.bonsai_path.clone();
    let bonsai_status = state.read().bonsai_status.clone();
    let endpoint = state.read().plugins.bonsai_endpoint.clone();
    let fallacies = state.read().plugins.fallacies;
    let dsm = state.read().plugins.dsm;
    let shelf_busy = state.read().shelf_busy.clone();
    let cards: Vec<(String, String, String, String, String)> = state
        .read()
        .shelf
        .iter()
        .map(|row| {
            let action = if shelf_busy.as_deref() == Some(row.id.as_str()) {
                "busy"
            } else if row.state == "ready" {
                "use"
            } else {
                "download"
            };
            let status = if row.active {
                "In use".to_string()
            } else if row.state == "ready" {
                "On disk".to_string()
            } else {
                "Not downloaded".to_string()
            };
            (
                row.id.clone(),
                row.name.clone(),
                format!("{} · {} · {}", row.role, row.runtime, row.size),
                status,
                action.to_string(),
            )
        })
        .collect();
    rsx! {
        main { class: "models",
            div { class: "label", "CONFIG" }
            p { class: "muted", "The studio and the local transcriber share config.yaml." }
            div { class: "label", "MODELS" }
            {model_card(state, "Transcription", "whisper.cpp", whisper, "Path to a ggml model", whisper_status, ModelField::Whisper)}
            {model_card(state, "Diarization", "pyannote.audio", diarize, "pyannote/speaker-diarization-3.1", "Model id".into(), ModelField::Diarize)}
            div { class: "label", "ACCESS" }
            div { class: "muted", "{token_line}" }
            input {
                class: "field",
                placeholder: "Paste a token to replace the saved one",
                value: "{token}",
                onfocus: move |_| state.write().editing += 1,
                onblur: move |_| {
                        let mut studio = state.write();
                        studio.editing = studio.editing.saturating_sub(1);
                    },
                oninput: move |event| state.write().token = event.value(),
            }
            div { class: "label", "PLUGINS" }
            div { class: "card",
                div { class: "toggle",
                    div {
                        b { "Fallacies" }
                        div { class: "muted", "One session. Laya scores each turn." }
                    }
                    button { class: if fallacies { "chip on" } else { "chip" }, onclick: move |_| state.write().toggle_plugin(false), if fallacies { "On" } else { "Off" } }
                }
            }
            div { class: "card",
                div { class: "toggle",
                    div {
                        b { "DSM-5" }
                        div { class: "muted", "Profiles across conversations. Evidence, not a diagnosis." }
                    }
                    button { class: if dsm { "chip on" } else { "chip" }, onclick: move |_| state.write().toggle_plugin(true), if dsm { "On" } else { "Off" } }
                }
            }
            div { class: "label", "ENGINES" }
            {model_card(state, "Laya", "Decision model for both plugins", laya, "Path to laya-f16.gguf", laya_status, ModelField::Laya)}
            {model_card(state, "Bonsai", "Optional correlation", bonsai, "Path to a Bonsai GGUF", bonsai_status, ModelField::Bonsai)}
            input {
                class: "field",
                placeholder: "http://127.0.0.1:8080",
                value: "{endpoint}",
                onfocus: move |_| state.write().editing += 1,
                onblur: move |_| {
                        let mut studio = state.write();
                        studio.editing = studio.editing.saturating_sub(1);
                    },
                oninput: move |event| state.write().plugins.bonsai_endpoint = event.value(),
            }
            div { class: "label", "SHELF" }
            p { class: "muted", "The same catalog as the Rust CLI. Download stores the weights on this machine. Use on a Whisper model points the studio at that file. A saved Hugging Face token is sent only to huggingface.co." }
            for (id, name, meta, status, action) in cards {
                {
                    let use_id = id.clone();
                    let download_id = id.clone();
                    rsx! {
                        div { class: "card", key: "{id}",
                            h2 { "{name}" }
                            div { class: "faint", "{meta}" }
                            div { class: "mono faint", "{status}" }
                            if action == "use" {
                                button { class: "textbtn", onclick: move |_| state.write().use_model(use_id.clone()), "Use" }
                            } else if action == "download" {
                                button { class: "textbtn", onclick: move |_| state.write().download_model(download_id.clone()), "Download" }
                            } else {
                                div { class: "muted", "Downloading" }
                            }
                        }
                    }
                }
            }
            button { class: "primary", onclick: move |_| state.write().save(true), "Save" }
            if let Some(toast) = state.read().toast.clone() {
                div { class: "toast", "{toast}" }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ModelField {
    Whisper,
    Diarize,
    Laya,
    Bonsai,
}

fn model_card(
    mut state: Signal<Studio>,
    title: &'static str,
    engine: &'static str,
    value: String,
    placeholder: &'static str,
    status: String,
    field: ModelField,
) -> Element {
    rsx! {
        div { class: "card",
            h2 { "{title}" }
            div { class: "faint", "{engine}" }
            input {
                class: "field",
                placeholder: "{placeholder}",
                value: "{value}",
                onfocus: move |_| state.write().editing += 1,
                onblur: move |_| {
                        let mut studio = state.write();
                        studio.editing = studio.editing.saturating_sub(1);
                    },
                oninput: move |event| {
                    let value = event.value();
                    match field {
                        ModelField::Whisper => state.write().whisper = value,
                        ModelField::Diarize => state.write().diarize = value,
                        ModelField::Laya => state.write().plugins.laya_path = value,
                        ModelField::Bonsai => state.write().plugins.bonsai_path = value,
                    }
                },
            }
            div { class: "mono faint", "{status}" }
        }
    }
}

fn phone(state: Signal<Studio>) -> Element {
    let screen = state.read().screen;
    rsx! {
        match screen {
            Screen::Library => rsx! { {sidebar(state)} },
            Screen::Models => rsx! { {models_page(state)} },
            Screen::Inspect => rsx! { {inspector(state, false)} },
            Screen::Session => rsx! { {stage(state, false)} },
        }
        div { class: "nav",
            {nav(state, Screen::Library, "Library")}
            {nav(state, Screen::Session, "Session")}
            {nav(state, Screen::Inspect, "Inspect")}
            {nav(state, Screen::Models, "Models")}
        }
    }
}

fn nav(mut state: Signal<Studio>, screen: Screen, label: &'static str) -> Element {
    let on = state.read().screen == screen;
    rsx! {
        button {
            class: if on { "on" } else { "" },
            onclick: move |_| state.write().screen = screen,
            "{label}"
        }
    }
}

fn watch(mut state: Signal<Studio>) -> Element {
    if state.read().screen == Screen::Library {
        return rsx! {
            {sidebar(state)}
            div { class: "bar",
                button { class: "primary", width: "auto", onclick: move |_| state.write().screen = Screen::Session, "Session" }
            }
        };
    }
    let title = state
        .read()
        .current()
        .map(|recording| recording.title.clone())
        .unwrap_or_else(|| "No recording".into());
    let playhead = state.read().playhead;
    let playing = state.read().playing;
    let caption = {
        let studio = state.read();
        studio
            .current()
            .and_then(|recording| {
                let index = studio.cue_at(playhead).or(studio.picked);
                index.and_then(|index| recording.cues.get(index).map(|cue| cue.plain()))
            })
            .unwrap_or_else(|| "The caption appears here.".into())
    };
    rsx! {
        main { class: "stage",
            div { class: "watch-caption",
                b { "{title}" }
                p { "{caption}" }
            }
            div { class: "bar",
                button { class: "primary", width: "auto", padding: "0 14px", onclick: move |_| state.write().toggle_play(), if playing { "Pause" } else { "Play" } }
                span { class: "clock", "{srt::transport_clock(playhead)}" }
                button { class: "chip", onclick: move |_| state.write().screen = Screen::Library, "Library" }
                button { class: "chip", onclick: move |_| state.write().step_cue(1), "Next" }
            }
        }
    }
}

fn monitor_copy(
    recording: &Recording,
    index: Option<usize>,
    playhead: f64,
) -> (String, String, String) {
    let Some(index) = index else {
        return (
            String::new(),
            String::new(),
            "No caption at the playhead.".into(),
        );
    };
    let Some(cue) = recording.cues.get(index) else {
        return (String::new(), String::new(), String::new());
    };
    let who = cue.speaker.clone().unwrap_or_default();
    if (cue.start_ms as f64) <= playhead && playhead < cue.end_ms as f64 {
        (who, cue.text.clone(), String::new())
    } else {
        let wait = (cue.start_ms as f64 - playhead).max(0.0) / 1000.0;
        (who, String::new(), format!("Next caption in {wait:.1}s"))
    }
}

fn view_origin(origin: f64, span: f64, duration: f64) -> f64 {
    let span = if duration > 0.0 { span.min(duration) } else { span };
    origin.clamp(0.0, (duration - span).max(0.0))
}

fn waveform_bars(peaks: &[f32], origin: f64, span: f64, duration: f64, count: usize) -> Vec<f32> {
    if peaks.is_empty() || duration <= 0.0 || span <= 0.0 || count == 0 {
        return vec![4.0; count];
    }
    let mut bars = Vec::with_capacity(count);
    let last = peaks.len() - 1;
    for index in 0..count {
        let start = origin + span * index as f64 / count as f64;
        let end = origin + span * (index + 1) as f64 / count as f64;
        if end <= 0.0 || start >= duration {
            bars.push(4.0);
            continue;
        }
        let from = ((start.max(0.0) / duration) * peaks.len() as f64).floor() as usize;
        let to = ((end.min(duration) / duration) * peaks.len() as f64).ceil() as usize;
        let from = from.min(last);
        let to = to.max(from + 1).min(peaks.len());
        let peak = peaks[from..to].iter().copied().fold(0.0, f32::max);
        bars.push((peak * 100.0).clamp(4.0, 100.0));
    }
    bars
}

fn playhead_pct(playhead: f64, origin: f64, span: f64) -> f64 {
    ((playhead - origin) / span * 100.0).clamp(0.0, 100.0)
}

fn gap_label(ms: Option<u64>) -> String {
    match ms {
        Some(ms) => format!("{:.2}s", ms as f32 / 1000.0),
        None => "none".into(),
    }
}

fn clock_short(ms: u64) -> String {
    srt::clock(ms)
}

#[cfg(test)]
mod tests {
    use super::fit_for;
    use super::cue_drawn_end;
    use super::gesture_zooms;
    use super::panned_origin;
    use super::playhead_pct;
    use super::zoom_window;
    use super::span_box;
    use crate::srt::Cue;
    use super::view_origin;
    use super::waveform_bars;
    use super::Fit;

    #[test]
    fn layout_follows_the_window() {
        assert_eq!(fit_for(1520.0, 940.0), Fit::Desk);
        assert_eq!(fit_for(1000.0, 800.0), Fit::Tablet);
        assert_eq!(fit_for(400.0, 800.0), Fit::Phone);
        assert_eq!(fit_for(218.0, 251.0), Fit::Watch);
        assert_eq!(fit_for(400.0, 200.0), Fit::Watch);
    }

    #[test]
    fn all_zoom_starts_at_the_beginning() {
        let duration = 1_241_026.0;
        assert_eq!(view_origin(480_000.0, duration, duration), 0.0);
        assert_eq!(view_origin(480_000.0, 90_000.0, duration), 480_000.0);
        assert_eq!(view_origin(-20.0, 90_000.0, duration), 0.0);
        assert_eq!(view_origin(1_200_000.0, 90_000.0, duration), duration - 90_000.0);
    }

    #[test]
    fn caption_span_matches_the_cue_and_holds_the_playhead() {
        let cues = [
            Cue {
                index: 11,
                start_ms: 73_279,
                end_ms: 78_589,
                speaker: Some("Roosevelt".into()),
                text: String::new(),
                raw: String::new(),
            },
            Cue {
                index: 12,
                start_ms: 78_239,
                end_ms: 83_039,
                speaker: Some("Roosevelt".into()),
                text: String::new(),
                raw: String::new(),
            },
        ];
        let drawn = cue_drawn_end(&cues, 0);
        assert_eq!(drawn, 78_239);
        let (previous, previous_width) = span_box(73_279, drawn, 0.0, 90_000.0);
        let (left, width) = span_box(78_239, 83_039, 0.0, 90_000.0);
        assert!(previous + previous_width <= left + 0.001);
        let head = playhead_pct(81_110.0, 0.0, 90_000.0);
        assert!(head + 0.001 >= left && head <= left + width + 0.001);
        let (clipped, clipped_width) = span_box(10_000, 40_000, 20_000.0, 15_000.0);
        assert_eq!(clipped, 0.0);
        assert!((clipped_width - 100.0).abs() < 0.01);
    }

    #[test]
    fn pinch_zooms_around_the_pointer_and_sidescroll_pans() {
        assert!(gesture_zooms(0.0, -40.0, false));
        assert!(gesture_zooms(80.0, -4.0, true));
        assert!(!gesture_zooms(60.0, 4.0, false));
        let (zoom, origin) = zoom_window(0.0, 90_000.0, 1_241_026.0, 45_000.0, 0.5);
        assert_eq!(zoom, Some(45_000.0));
        assert!((origin - 22_500.0).abs() < 0.1);
        let (zoom, origin) = zoom_window(0.0, 90_000.0, 100_000.0, 10_000.0, 2.0);
        assert_eq!(zoom, None);
        assert_eq!(origin, 0.0);
        assert!((panned_origin(0.0, 90_000.0, 1_241_026.0, 100.0, 900.0) - 10_000.0).abs() < 0.1);
        assert_eq!(panned_origin(0.0, 1_241_026.0, 1_241_026.0, 200.0, 900.0), 0.0);
    }

    #[test]
    fn waveform_ignores_samples_past_the_recording() {
        let peaks = vec![0.5; 960];
        let bars = waveform_bars(&peaks, 30_000.0, 1_241_026.0, 1_241_026.0, 120);
        assert_eq!(bars.len(), 120);
        assert!(bars.iter().all(|bar| *bar >= 4.0));
    }
}
