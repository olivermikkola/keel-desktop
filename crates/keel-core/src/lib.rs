pub mod accounts;
pub mod agent;
pub mod appimage;
pub mod apps;
pub mod audio;
pub mod carousel;
pub mod compaction;
pub mod decide;
pub mod download_queue;
pub mod eval_cases;
pub mod firewall;
pub mod formulas;
pub mod github;
pub mod gmail;
pub mod guard;
pub mod hardware;
pub mod harnesses;
pub mod job_check;
pub mod mcp;
pub mod mobile_host;
pub mod model_check;
pub mod models;
pub mod packs;
pub mod phone_keys;
pub mod picture_setup;
pub mod plan;
pub mod powerpoint;
pub mod remote;
pub mod runtime;
pub mod scans;
pub mod sessions;
pub mod spreadsheets;
pub mod sql_sandbox;
pub mod thread_folder;
pub mod tool_setup;
pub mod tools;
mod watched_folder;
pub mod web_search;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub mod images;
pub mod job_clock;
pub mod job_runs;
pub mod keep_awake;

pub mod context;
pub mod documents;
pub mod projects;
pub mod setup;

pub mod recording;
pub mod streaming;

pub mod lan_host;
pub mod publish;
pub mod updates;
pub mod video;
pub mod video_setup;
pub mod voice;
pub mod voice_setup;
pub mod word;
mod word_create;
pub mod workbook_edit;
pub mod workbook_shape;
pub mod worktrees;
