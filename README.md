## Requirements

- Rust
- ffmpeg
- Python 3.10, for the studio's local transcribe button
- A ggml whisper model and the sherpa diarization models in `config.tpl.yaml`

## Caption studio

The desktop app is a Dioxus caption studio: a monitor for the active cue, a timeline of the SRT, and a cue sheet with reading-speed marks.

```bash
cd desktop
cargo run --release
```

It opens the sample library (Roosevelt's first inaugural, the "ask not" excerpt, and a three-speaker sample). A session can start from an SRT, an audio file, or a microphone recording. Space plays the session audio and moves the caption with it. The left and right keys move between cues. The window reflows for a tablet, a phone, and a watch-sized frame.

Each session is an [Open Knowledge Format](https://github.com/open-knowledge-format/open-knowledge-format) 0.3 bundle. The Package tab lists the concepts, assets, and log in that bundle.

Models live in `config.yaml` (copy `config.tpl.yaml`). The Models page edits the transcription model path, the diarization model id, and the Hugging Face token. The same page lists the Rust CLI catalog: Download fetches a weight, and Use on a Whisper model points the studio at that file. A saved token is sent only when the file is on huggingface.co. Transcribe locally runs the Python CLI and reads the same file.

Two plugins sit in the right pane, and each one can be turned off from Models. Fallacies asks Laya about the open session. DSM-5 asks Laya for evidence themes and keeps a profile for each speaker label across the library. A local Bonsai server can correlate a profile. The panes say what they are: draft evidence, not a diagnosis. Point `engines.laya.path` at a Laya GGUF and, if you want correlation, `engines.bonsai.path` plus `engines.bonsai.endpoint`.

## Python command line

The studio's Transcribe button calls this CLI. If it writes `diarized_transcription.srt`, the studio loads that file.

```bash
python3 -m venv venv
source venv/bin/activate
python -m socioscope transcribe <file|directory>
```

## Rust command line

The Rust CLI transcribes with the engine selected in `config.yaml`.

```bash
cp config.tpl.yaml config.yaml
cargo run --manifest-path rust/socioscope/Cargo.toml --release -- transcribe <file|directory>
```

## Web UI

`socioscope-web` is a separate package. It serves a responsive app with axum, a vendored copy of HTMX 2.0.4, and Tailwind.

```bash
cargo run --manifest-path rust/socioscope-web/Cargo.toml --release
```

The page listens on `127.0.0.1:3210`. Set `SOCIOSCOPE_WEB_ADDR` to change it, and `SOCIOSCOPE_DATA` to change where packages are written (the default is `./socioscope-data`).

Record uses an emulated microphone: the opening of the first Kennedy–Nixon debate (26 September 1960, [archive.org](https://archive.org/details/1960_kennedy-nixon_1)), played at 1×. If `tests/data/jfk-rmn.mp3` is present, the record screen also offers the full 16 minute tape. The samples that arrive are stored as the original recording. Cues from the prepared opening alignment appear as the clock advances.

Open stores the original file in the package and runs the same transcribe path as the CLI.

Each session is an [OKF](https://github.com/GoogleCloudPlatform/open-knowledge-format) v0.2 bundle: `index.md`, `log.md`, a session note, the recording note, the diarized transcript, speaker notes, and `references/` for the audio and SRT. The app lists those packages and opens each note.

## Models

`socioscope models` lists, downloads, and selects weights. The shelf is `rust/socioscope/models/catalog.yaml`. It is sized for an M3 Max with about 24 GB free. QVAC is not the downloader. The CLI runs each model with the engine that can load it:

- Whisper stays on whisper.cpp, and pyannote plus 3D-Speaker stays on sherpa-onnx. Both are linked in.
- Whistle runs on the Cactus runner, downloaded next to the weights on first use.
- Parakeet TDT 0.6B v3 and Nemotron 3 Diarization run on audio.cpp. The shelf stores the GGUF packages that engine loads, which are the audio.cpp conversions of those checkpoints. The first transcription downloads the audio.cpp build for this machine: Metal on a Mac, CPU on Linux. The Linux build of 0.9.5 wants glibc 2.43, so Ubuntu 24.04 cannot run that prebuilt.
- Voz and Who run through the Desert Ant Node packages. Voz uses the ONNX graphs, so the same command works on Linux and on a Mac. Who uses the native package: Core ML on a Mac, LiteRT on Linux. Node and npm are required for those two. Who's package is source-available.

`use` writes the engine name into the config beside the weight path, and the next transcribe follows it.

```bash
cargo run --manifest-path rust/socioscope/Cargo.toml -- models list
cargo run --manifest-path rust/socioscope/Cargo.toml -- models download whisper-tiny-en
cargo run --manifest-path rust/socioscope/Cargo.toml -- models use whisper-tiny-en
```

Downloads go to `SOCIOSCOPE_MODELS` or `./socioscope-models`. `use` rewrites `SOCIOSCOPE_CONFIG` or `./config.yaml` and keeps the Hugging Face token. The web shelf calls this CLI. It looks for `SOCIOSCOPE_BIN`, then a `socioscope` binary next to the server, then `PATH`.

## Specs

Cucumber specs are grouped by command under `rust/socioscope/specs`.

```bash
cargo test --manifest-path rust/Cargo.toml -p socioscope --lib
cargo test --manifest-path rust/Cargo.toml -p socioscope --test specs
cargo test --manifest-path rust/Cargo.toml -p socioscope-web
```
