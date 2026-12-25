//! Voice with one button: two small programs and three models, all pinned.
//!
//! Parakeet (through `parakeet-cli` from whisper.cpp) listens and Piper reads
//! aloud. `scripts/build-speech-tools.sh` builds both. They run as separate
//! programs on this computer, and nothing is uploaded.

use crate::tool_setup::{exe, Tool, ToolCatalog};
use anyhow::{bail, Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

const LISTEN_MODEL: &str = "ggml-parakeet-tdt-0.6b-v3-q8_0.bin";
const FINNISH_VOICE: &str = "fi_FI-harri-medium.onnx";
const ENGLISH_VOICE: &str = "en_US-joe-medium.onnx";

pub fn voice() -> Tool {
    Tool {
        id: "voice",
        title: "Voice",
        catalog: catalog(),
        unpacked_bytes: 100 * 1024 * 1024,
        check: |home| {
            let found = programs(home, PathBuf::new());
            if !found.listen.is_file() || !found.speak.is_file() {
                bail!("The Voice download was incomplete. Try again.");
            }
            Ok(())
        },
    }
}

fn catalog() -> ToolCatalog {
    serde_json::from_str(include_str!("voice-catalog.json")).expect("bundled voice catalog")
}

struct Installed {
    listen: PathBuf,
    speak: PathBuf,
    pronunciation: PathBuf,
    models: PathBuf,
}

fn programs(home: &Path, models: PathBuf) -> Installed {
    let base = home.join("keel-speech");
    Installed {
        listen: exe(base.join("listen").join("parakeet-cli")),
        speak: exe(base.join("piper").join("bin").join("piper_exe")),
        pronunciation: base.join("piper").join("share").join("espeak-ng-data"),
        models,
    }
}

fn installed(data: &Path) -> Option<Installed> {
    let voice = voice();
    Some(programs(&voice.installed(data)?, voice.models(data)))
}

fn threads() -> String {
    let all = std::thread::available_parallelism().map_or(4, |n| n.get());
    (all / 2).clamp(2, 8).to_string()
}

fn run(program: &Path, args: &[&std::ffi::OsStr], input: &str) -> Result<String> {
    let mut command = crate::appimage::std_command(program);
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
pub fn listen(data: &Path, audio: &Path) -> Option<Result<String>> {
    let voice = installed(data)?;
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
pub fn speak(data: &Path, text: &str, output: &Path) -> Option<Result<()>> {
    let voice = installed(data)?;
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

/// Puts a stand-in for the voice program where the real one is installed.
#[cfg(all(test, unix))]
pub(crate) fn install_stand_in(data: &Path, speak_script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let voice = voice();
    let home = voice.home(data, voice.program().unwrap());
    let models = voice.models(data);
    std::fs::create_dir_all(&models).unwrap();
    for model in &voice.catalog.models {
        std::fs::write(models.join(&model.name), "").unwrap();
    }
    let speak = programs(&home, models).speak;
    std::fs::create_dir_all(speak.parent().unwrap()).unwrap();
    std::fs::write(&speak, speak_script).unwrap();
    std::fs::set_permissions(&speak, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_download_is_pinned() {
        let catalog = catalog();
        crate::tool_setup::assert_pinned(&catalog);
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
