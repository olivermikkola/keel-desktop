//! Voice capture helpers for the desktop composer.
//!
//! The frontend records microphone audio, encodes it as 16 kHz mono PCM WAV in
//! the webview, and hands the bytes to the Tauri command layer. This module
//! validates that clip before it reaches a local STT runner, and reads TTS
//! artifacts back as bounded data URLs for in-app playback.
//!
//! Nothing here uploads audio: clips live under `{data_dir}/voice-clips/` (a
//! short-lived scratch area the user can clear) and playback reads a local WAV.

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Composer recordings are capped at two minutes of 16 kHz mono PCM16 (~3.8 MB).
/// The byte cap is a hard stop in case the frontend sends something else.
pub const MAX_VOICE_CLIP_BYTES: usize = 8 * 1024 * 1024;

/// Playback is bounded so a malformed or huge artifact cannot be inlined.
pub const MAX_SPEECH_PLAYBACK_BYTES: u64 = 32 * 1024 * 1024;

/// Trim long replies for read-aloud; the runner speaks one request at a time.
pub const MAX_SPEECH_CHARS: usize = 4_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WavInfo {
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
}

/// Parse the RIFF/WAVE header far enough to trust a local STT runner with it.
///
/// Accepts uncompressed PCM only (`audio_format == 1`); Whisper.cpp does not
/// take float or compressed containers through `-f`.
pub fn wav_info(bytes: &[u8]) -> Result<WavInfo> {
    if bytes.len() < 12 {
        bail!("Voice clip is too small to be a WAV file.");
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("Voice clip is not a RIFF/WAVE file.");
    }
    let mut offset = 12usize;
    let mut info: Option<WavInfo> = None;
    let mut found_data = false;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(
            bytes[offset + 4..offset + 8]
                .try_into()
                .expect("4-byte chunk size"),
        ) as usize;
        let body_start = offset + 8;
        let body_end = body_start.saturating_add(size);
        if body_end > bytes.len() {
            bail!("Voice clip WAV chunk is truncated.");
        }
        if id == b"fmt " && info.is_none() {
            if size < 16 {
                bail!("Voice clip WAV format chunk is too short.");
            }
            let body = &bytes[body_start..body_end];
            let audio_format = u16::from_le_bytes([body[0], body[1]]);
            let channels = u16::from_le_bytes([body[2], body[3]]);
            let sample_rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            let bits_per_sample = u16::from_le_bytes([body[14], body[15]]);
            if audio_format != 1 {
                bail!("Voice clip must be uncompressed PCM audio.");
            }
            if channels == 0 || channels > 2 {
                bail!("Voice clip must have one or two channels.");
            }
            if !(8_000..=96_000).contains(&sample_rate) {
                bail!("Voice clip sample rate {sample_rate} Hz is out of range.");
            }
            if bits_per_sample != 16 {
                bail!("Voice clip must be 16-bit PCM audio.");
            }
            info = Some(WavInfo {
                channels,
                sample_rate,
                bits_per_sample,
            });
        } else if id == b"data" {
            found_data = true;
        }
        // Chunks are word-aligned.
        offset = body_end + (size % 2);
    }
    let info = info.context("Voice clip has no WAV format chunk.")?;
    if !found_data {
        bail!("Voice clip has no audio data chunk.");
    }
    Ok(info)
}

/// Persist a validated microphone clip under `{data_dir}/voice-clips/`.
pub fn save_voice_clip(data_dir: &Path, bytes: &[u8]) -> Result<PathBuf> {
    if bytes.is_empty() {
        bail!("Voice clip is empty.");
    }
    if bytes.len() > MAX_VOICE_CLIP_BYTES {
        bail!(
            "Voice clip is larger than {} MB; record a shorter message.",
            MAX_VOICE_CLIP_BYTES / (1024 * 1024)
        );
    }
    wav_info(bytes)?;
    let dir = data_dir.join("voice-clips");
    fs::create_dir_all(&dir).context("create voice-clips directory")?;
    let path = dir.join(format!("{}.wav", uuid::Uuid::new_v4()));
    fs::write(&path, bytes).context("write voice clip")?;
    Ok(path)
}

/// Turn a reply into what a voice should say: no code blocks, no Markdown
/// marks, shortened without cutting a word in half.
pub fn speech_text(text: &str) -> Result<String> {
    let collapsed = without_markdown(text);
    if collapsed.is_empty() {
        bail!("There is no text to read aloud.");
    }
    if collapsed.chars().count() <= MAX_SPEECH_CHARS {
        return Ok(collapsed);
    }
    let mut out = String::new();
    for word in collapsed.split(' ') {
        if out.chars().count() + word.chars().count() + 1 > MAX_SPEECH_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        out = collapsed.chars().take(MAX_SPEECH_CHARS).collect();
    }
    Ok(out)
}

fn without_markdown(text: &str) -> String {
    let mut lines: Vec<(bool, String)> = Vec::new();
    let mut in_code = false;
    let mut new_block = true;
    for line in text.lines().map(str::trim) {
        if line.starts_with("```") || line.starts_with("~~~") {
            in_code = !in_code;
            new_block = true;
            continue;
        }
        let ruler = line
            .chars()
            .all(|c| matches!(c, '|' | '-' | ':' | '=' | '*' | '_' | ' '));
        if in_code || ruler {
            new_block = true;
            continue;
        }
        let unquoted = line.trim_start_matches(['>', ' ']);
        let item = ["- ", "* ", "+ "]
            .iter()
            .find_map(|mark| unquoted.strip_prefix(mark));
        let heading = unquoted.starts_with('#');
        let table = unquoted.starts_with('|');
        let numbered = unquoted
            .split_once([' ', '\t'])
            .is_some_and(|(n, _)| n.ends_with('.') && n[..n.len() - 1].parse::<u32>().is_ok());
        let body = item.unwrap_or(unquoted).trim_start_matches('#');
        let body = if table {
            body.trim_matches(['|', ' ']).replace('|', ", ")
        } else {
            body.to_string()
        };
        let starts = new_block || item.is_some() || heading || table || numbered;
        lines.push((starts, plain_words(&body)));
        new_block = heading || table;
    }
    let mut out = String::new();
    for (starts, line) in lines.iter().filter(|(_, line)| !line.is_empty()) {
        // A pause where the screen shows a new line, bullet or paragraph.
        if *starts && out.ends_with(char::is_alphanumeric) {
            out.push('.');
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(line);
    }
    out
}

/// One line without links, emphasis, backticks and emoji.
fn plain_words(line: &str) -> String {
    let mut text = String::new();
    let mut rest = line;
    // `[words](address)` is read as its words.
    while let Some(middle) = rest.find("](") {
        let Some(end) = rest[middle..].find(')') else {
            break;
        };
        match rest[..middle].rfind('[') {
            Some(start) => {
                text.push_str(rest[..start].trim_end_matches('!'));
                text.push_str(&rest[start + 1..middle]);
            }
            None => text.push_str(&rest[..middle]),
        }
        rest = &rest[middle + end + 1..];
    }
    text.push_str(rest);
    text.split_whitespace()
        .map(|word| {
            // Only the site is worth hearing from a web address.
            let word = match word.split_once("://") {
                Some((_, address)) => address.split('/').next().unwrap_or(address),
                None => word,
            };
            if word == "*" {
                return word.to_string();
            }
            word.replace("__", "")
                .replace("~~", "")
                .chars()
                .filter(|c| {
                    !matches!(c, '*' | '`' | '\u{200d}' | '\u{fe0f}' | '\u{2600}'..='\u{27bf}' | '\u{1f000}'..='\u{1faff}')
                })
                .collect()
        })
        .filter(|word: &String| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Read a local WAV as a data URL so the webview can play it without exposing
/// the app data directory over a custom protocol.
pub fn wav_data_url(path: &Path) -> Result<String> {
    if path.extension().and_then(|e| e.to_str()) != Some("wav") {
        bail!("Only local WAV speech files can be played here.");
    }
    let mut file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_SPEECH_PLAYBACK_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SPEECH_PLAYBACK_BYTES {
        bail!("Speech file is too large to play in the app.");
    }
    if wav_info(&bytes).is_err() {
        bail!("Speech runner did not produce a valid WAV file.");
    }
    Ok(format!("data:audio/wav;base64,{}", STANDARD.encode(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav_bytes(sample_rate: u32, channels: u16, bits: u16) -> Vec<u8> {
        let data_len = 32u32;
        let byte_rate = sample_rate * channels as u32 * bits as u32 / 8;
        let block_align = channels * bits / 8;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend(std::iter::repeat_n(0u8, data_len as usize));
        out
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("keel-voice-{name}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn accepts_16k_mono_pcm16() {
        let info = wav_info(&wav_bytes(16_000, 1, 16)).unwrap();
        assert_eq!(
            info,
            WavInfo {
                channels: 1,
                sample_rate: 16_000,
                bits_per_sample: 16
            }
        );
    }

    #[test]
    fn rejects_non_wav_and_float_audio() {
        assert!(wav_info(b"not a wav at all").is_err());
        let mut float = wav_bytes(16_000, 1, 16);
        float[20] = 3; // audio_format = IEEE float
        assert!(wav_info(&float).is_err());
        let mut wide = wav_bytes(16_000, 1, 16);
        wide[34] = 32; // bits_per_sample = 32
        assert!(wav_info(&wide).is_err());
    }

    #[test]
    fn rejects_truncated_chunk() {
        let mut bytes = wav_bytes(16_000, 1, 16);
        bytes.truncate(bytes.len() - 8);
        assert!(wav_info(&bytes).is_err());
    }

    #[test]
    fn saves_a_validated_clip_under_the_data_dir() {
        let dir = temp_dir("save");
        let path = save_voice_clip(&dir, &wav_bytes(16_000, 1, 16)).unwrap();
        assert!(path.starts_with(dir.join("voice-clips")));
        assert!(path.is_file());
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("wav"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn refuses_overlong_or_empty_clips() {
        let dir = temp_dir("cap");
        assert!(save_voice_clip(&dir, b"").is_err());
        let big = vec![0u8; MAX_VOICE_CLIP_BYTES + 1];
        assert!(save_voice_clip(&dir, &big).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn speech_text_collapses_and_truncates_on_a_word_boundary() {
        assert_eq!(speech_text("  hello \n world ").unwrap(), "hello world");
        assert!(speech_text("   ").is_err());
        let long = "word ".repeat(2_000);
        let out = speech_text(&long).unwrap();
        assert!(out.chars().count() <= MAX_SPEECH_CHARS);
        assert!(!out.ends_with(' '));
        assert!(out.ends_with("word"));
    }

    #[test]
    fn speech_text_leaves_out_what_is_only_for_the_eyes() {
        let reply = "## Yhteenveto 🎉\n\nKokous on **tiistaina** kello `9.30`.\nTuo\nkuitit.\n\n- Hae [lasku](https://example.com/a)\n- Katso https://moesystems.fi/keel/x\n1. Laske 2 * 3\n\n```sh\nrm -rf build\n```\n\n| Kuu | Summa |\n|---|---|\n| Loka | 68 |\n";
        assert_eq!(
            speech_text(reply).unwrap(),
            "Yhteenveto. Kokous on tiistaina kello 9.30. Tuo kuitit. Hae lasku. Katso moesystems.fi. 1. Laske 2 * 3. Kuu , Summa. Loka , 68"
        );
        assert!(speech_text("```\nonly code\n```").is_err());
    }

    #[test]
    fn wav_data_url_round_trips_and_rejects_other_extensions() {
        let dir = temp_dir("play");
        let path = dir.join("clip.wav");
        fs::write(&path, wav_bytes(16_000, 1, 16)).unwrap();
        let url = wav_data_url(&path).unwrap();
        assert!(url.starts_with("data:audio/wav;base64,"));
        let txt = dir.join("clip.txt");
        fs::write(&txt, b"hi").unwrap();
        assert!(wav_data_url(&txt).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
