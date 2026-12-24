//! Voice with one button: two small programs and three models, all pinned.
//!
//! Parakeet (through `parakeet-cli` from whisper.cpp) listens and Piper reads
//! aloud. `scripts/build-speech-tools.sh` builds both. They run as separate
//! programs on this computer, and nothing is uploaded.

use crate::models::DownloadProgress;
use crate::setup::{require_download_space, unpack_runtime, RuntimeAsset};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::sync::watch;

/// What progress events for this download are called.
pub const DOWNLOAD_ID: &str = "voice";
const LISTEN_MODEL: &str = "ggml-parakeet-tdt-0.6b-v3-q8_0.bin";
const FINNISH_VOICE: &str = "fi_FI-harri-medium.onnx";
const ENGLISH_VOICE: &str = "en_US-joe-medium.onnx";
/// Room for the unpacked programs.
const UNPACKED_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub struct VoiceCatalog {
    programs: BTreeMap<String, RuntimeAsset>,
    models: Vec<RuntimeAsset>,
}

impl VoiceCatalog {
    pub fn bundled() -> Self {
        serde_json::from_str(include_str!("voice-catalog.json")).expect("bundled voice catalog")
    }

    fn program(&self) -> Option<&RuntimeAsset> {
        let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        self.programs.get(&platform)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VoiceStatus {
    /// False when there are no programs for this kind of computer.
    pub available: bool,
    pub installed: bool,
    /// The whole download, for the button.
    pub bytes: u64,
}

fn root(data: &Path) -> PathBuf {
    data.join("voice")
}

/// The programs live in a folder named after their checksum, so a new version
/// of Keel never runs the old ones.
fn programs(data: &Path, asset: &RuntimeAsset) -> PathBuf {
    root(data).join(format!("programs-{}", &asset.sha256[..12]))
}

fn exe(path: PathBuf) -> PathBuf {
    path.with_extension(std::env::consts::EXE_EXTENSION)
}

struct Installed {
    listen: PathBuf,
    speak: PathBuf,
    pronunciation: PathBuf,
    models: PathBuf,
}

fn installed(data: &Path, catalog: &VoiceCatalog) -> Option<Installed> {
    let base = programs(data, catalog.program()?).join("keel-speech");
    let models = root(data).join("models");
    // Downloads get their final name only after the checksum matched.
    let complete = catalog
        .models
        .iter()
        .all(|m| models.join(&m.name).is_file());
    let found = Installed {
        listen: exe(base.join("listen").join("parakeet-cli")),
        speak: exe(base.join("piper").join("bin").join("piper_exe")),
        pronunciation: base.join("piper").join("share").join("espeak-ng-data"),
        models,
    };
    (complete && found.listen.is_file() && found.speak.is_file()).then_some(found)
}

pub fn status(data: &Path, catalog: &VoiceCatalog) -> VoiceStatus {
    let program = catalog.program();
    VoiceStatus {
        available: program.is_some(),
        installed: installed(data, catalog).is_some(),
        bytes: program.map_or(0, |p| p.bytes) + catalog.models.iter().map(|m| m.bytes).sum::<u64>(),
    }
}

/// Downloads what is missing. A cancelled or lost download continues next time.
pub async fn install<F>(
    data: &Path,
    catalog: &VoiceCatalog,
    mut cancel: watch::Receiver<bool>,
    mut progress: F,
) -> Result<()>
where
    F: FnMut(DownloadProgress),
{
    let program = catalog
        .program()
        .context("Voice is not available for this kind of computer yet.")?;
    let total = status(data, catalog).bytes;
    let root = root(data);
    let models = root.join("models");
    std::fs::create_dir_all(&models)?;
    let home = programs(data, program);
    let archive = root.join(&program.name);

    let mut jobs = Vec::new();
    if !home.is_dir() {
        jobs.push((program, archive.clone()));
    }
    for model in &catalog.models {
        let file = models.join(&model.name);
        if !file.is_file() {
            jobs.push((model, file));
        }
    }
    let missing: u64 = jobs.iter().map(|(asset, _)| asset.bytes).sum();
    require_download_space(&archive, missing, UNPACKED_BYTES)?;
    let mut before = total - missing;
    for (asset, file) in jobs {
        crate::models::download_with_pause(
            &asset.url,
            &file,
            Some(&asset.sha256),
            DOWNLOAD_ID,
            Some(&mut cancel),
            |step| {
                progress(DownloadProgress {
                    model_id: DOWNLOAD_ID.into(),
                    downloaded_bytes: before + step.downloaded_bytes,
                    total_bytes: Some(total),
                    done: false,
                    error: step.error,
                })
            },
        )
        .await?;
        before += asset.bytes;
        if file == archive {
            unpack(&archive, &home)?;
        }
    }
    if installed(data, catalog).is_none() {
        bail!("The voice download was incomplete. Try again.");
    }
    Ok(())
}

fn unpack(archive: &Path, home: &Path) -> Result<()> {
    let temporary = home.with_extension("unpacking");
    let _ = std::fs::remove_dir_all(&temporary);
    std::fs::create_dir_all(&temporary)?;
    if let Err(error) = unpack_runtime(archive, &temporary) {
        let _ = std::fs::remove_dir_all(&temporary);
        return Err(error);
    }
    std::fs::rename(&temporary, home)?;
    let _ = std::fs::remove_file(archive);
    Ok(())
}

/// Deletes the programs and models Keel downloaded for Voice.
pub fn remove(data: &Path) -> Result<()> {
    match std::fs::remove_dir_all(root(data)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

fn threads() -> String {
    let all = std::thread::available_parallelism().map_or(4, |n| n.get());
    (all / 2).clamp(2, 8).to_string()
}

fn run(program: &Path, args: &[&std::ffi::OsStr], input: &str) -> Result<String> {
    let mut command = crate::appimage::std_command(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context(
            "Could not start the voice program. Remove Voice in Settings and set it up again.",
        )?;
    // The programs read everything before they write, so this cannot block.
    let sent = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(input.as_bytes()));
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let details = String::from_utf8_lossy(&output.stderr);
        let last = details.lines().rev().find(|line| !line.trim().is_empty());
        bail!(
            "The voice program stopped: {}",
            last.unwrap_or("no reason given")
        );
    }
    sent.transpose()?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Writes down what is said in a WAV file. `None` when Voice is not set up.
pub fn listen(data: &Path, catalog: &VoiceCatalog, audio: &Path) -> Option<Result<String>> {
    let voice = installed(data, catalog)?;
    let model = voice.models.join(LISTEN_MODEL);
    let threads = threads();
    Some(run(
        &voice.listen,
        &[
            "-np".as_ref(),
            "-t".as_ref(),
            threads.as_ref(),
            "-m".as_ref(),
            model.as_os_str(),
            "-f".as_ref(),
            audio.as_os_str(),
        ],
        "",
    ))
}

/// Reads `text` aloud into a WAV file. `None` when Voice is not set up.
pub fn speak(data: &Path, catalog: &VoiceCatalog, text: &str, output: &Path) -> Option<Result<()>> {
    let voice = installed(data, catalog)?;
    let model = voice.models.join(if is_finnish(text) {
        FINNISH_VOICE
    } else {
        ENGLISH_VOICE
    });
    let spoken = (|| {
        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent)?;
        }
        run(
            &voice.speak,
            &[
                "--model".as_ref(),
                model.as_os_str(),
                "--espeak_data".as_ref(),
                voice.pronunciation.as_os_str(),
                "-f".as_ref(),
                output.as_os_str(),
            ],
            &format!("{text}\n"),
        )?;
        let speech = pcm16_wav(&std::fs::read(output)?)?;
        std::fs::write(output, speech)?;
        Ok(())
    })();
    Some(spoken)
}

/// Piper writes 32-bit float sound. 16-bit is half the size, plays everywhere
/// and is what the rest of Keel accepts.
fn pcm16_wav(wav: &[u8]) -> Result<Vec<u8>> {
    // Piper's header is always the same 44 bytes: RIFF, fmt (16 bytes), data.
    let float_mono = wav.len() > 44
        && wav.starts_with(b"RIFF")
        && &wav[8..16] == b"WAVEfmt "
        && wav[20..24] == [3, 0, 1, 0]
        && wav[34..40] == *b"\x20\0data";
    if !float_mono {
        bail!("The voice program wrote no sound that Keel can play.");
    }
    let rate = u32::from_le_bytes(wav[24..28].try_into()?);
    let (samples, _) = wav[44..].as_chunks::<4>();
    let bytes = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(b"\x02\0\x10\0data");
    out.extend_from_slice(&bytes.to_le_bytes());
    for sample in samples {
        let value = f32::from_le_bytes(*sample).clamp(-1.0, 1.0);
        out.extend_from_slice(&((value * 32767.0) as i16).to_le_bytes());
    }
    Ok(out)
}

/// Keel has a Finnish and an English voice, so this only tells those two apart.
fn is_finnish(text: &str) -> bool {
    const FINNISH: &[&str] = &[
        "ja", "on", "ei", "että", "se", "oli", "mutta", "kun", "niin", "tai", "ovat", "voit",
        "olen", "sinun", "minä", "sinä", "tämä", "myös", "vain", "jos", "kuin", "hei", "kiitos",
        "mitä", "miten",
    ];
    const ENGLISH: &[&str] = &[
        "the", "and", "is", "of", "to", "in", "a", "that", "it", "you", "for", "are", "with",
        "this", "was", "be", "or", "not", "i", "can", "your", "hello", "thanks", "what",
    ];
    let mut score = 0i32;
    for word in text
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty())
    {
        let word = word.to_lowercase();
        if FINNISH.contains(&word.as_str()) {
            score += 2;
        } else if ENGLISH.contains(&word.as_str()) {
            score -= 2;
        } else if word.contains(['ä', 'ö'])
            || ["aa", "ii", "uu", "kk"].iter().any(|p| word.contains(p))
        {
            score += 1;
        }
    }
    score > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_download_is_pinned() {
        let catalog = VoiceCatalog::bundled();
        for asset in catalog.programs.values().chain(&catalog.models) {
            assert!(asset.url.starts_with("https://"), "{}", asset.name);
            assert!(!asset.url.contains("/main/"), "{}", asset.name);
            assert_eq!(asset.sha256.len(), 64, "{}", asset.name);
            assert!(asset.bytes > 0, "{}", asset.name);
        }
        for name in [LISTEN_MODEL, FINNISH_VOICE, ENGLISH_VOICE] {
            assert!(catalog.models.iter().any(|m| m.name == name), "{name}");
        }
    }

    #[test]
    fn pipers_sound_becomes_a_file_keel_can_play() {
        let mut piper = b"RIFF\x30\0\0\0WAVEfmt \x10\0\0\0\x03\0\x01\0".to_vec();
        piper.extend_from_slice(&22_050u32.to_le_bytes());
        piper.extend_from_slice(&88_200u32.to_le_bytes());
        piper.extend_from_slice(b"\x04\0\x20\0data\x0c\0\0\0");
        for sample in [0.5f32, -1.5, 0.0] {
            piper.extend_from_slice(&sample.to_le_bytes());
        }
        assert!(crate::voice::wav_info(&piper).is_err());
        let wav = pcm16_wav(&piper).unwrap();
        let info = crate::voice::wav_info(&wav).unwrap();
        assert_eq!((info.sample_rate, info.channels), (22_050, 1));
        let samples: Vec<i16> = wav[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|s| i16::from_le_bytes(*s))
            .collect();
        assert_eq!(samples, [16383, -32767, 0]);
        assert!(pcm16_wav(b"not sound").is_err());
    }

    #[test]
    fn picks_the_voice_by_language() {
        for text in [
            "Hei! Miten voin auttaa?",
            "Kokous on tiistaina kello 9.30.",
            "Lähetin sähköpostin Microsoft Teams -kokouksesta.",
            "Avaa Settings ja valitse Voice.",
        ] {
            assert!(is_finnish(text), "{text}");
        }
        for text in [
            "Hello! How can I help?",
            "The meeting is on Tuesday in Jyväskylä.",
            "Done.",
            "I sent the bookkeeping file to Matti Meikäläinen.",
        ] {
            assert!(!is_finnish(text), "{text}");
        }
    }
}
