use serde::{Deserialize, Serialize};

pub(crate) const OPUS_BITRATE: i32 = 18_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioFormat {
    #[default]
    M4a,
    Mp3,
    Wav,
    Ogg,
}

impl AudioFormat {
    pub const ALL: [Self; 4] = [Self::M4a, Self::Ogg, Self::Mp3, Self::Wav];

    pub fn name(self) -> &'static str {
        match self {
            Self::M4a => "M4A",
            Self::Mp3 => "MP3",
            Self::Wav => "WAV",
            Self::Ogg => "Opus",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::M4a => "AAC · 约 720 KB / 分钟",
            Self::Ogg => "语音 · 约 135 KB / 分钟",
            Self::Mp3 => "兼容 · 约 960 KB / 分钟",
            Self::Wav => "无损 · 约 5.8 MB / 分钟",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::M4a => "m4a",
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Ogg => "ogg",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TalkMode {
    #[default]
    Hold,
    Toggle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodexMode {
    Local,
    CopyOnly,
    Attach,
    Send,
}
