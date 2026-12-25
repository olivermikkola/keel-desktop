use serde::{Deserialize, Serialize};

/// Built-in app presets mirroring Keel Mobile, adapted for desktop workflows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AppPreset {
    #[default]
    Chat,
    General,
    Code,
    Websites,
    Sheets,
    Docs,
    Study,
    Slides,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppPresetInfo {
    pub id: AppPreset,
    pub title: String,
    pub summary: String,
    pub starters: Vec<String>,
    pub tools: Vec<String>,
    pub mode: String,
}

impl AppPreset {
    pub fn all() -> &'static [AppPreset] {
        &[
            AppPreset::Chat,
            AppPreset::General,
            AppPreset::Code,
            AppPreset::Websites,
            AppPreset::Sheets,
            AppPreset::Docs,
            AppPreset::Study,
            AppPreset::Slides,
        ]
    }

    pub fn title(self) -> &'static str {
        match self {
            AppPreset::Chat => "Chat",
            AppPreset::General => "Work",
            AppPreset::Code => "Code",
            AppPreset::Websites => "Web Pages",
            AppPreset::Sheets => "Spreadsheets",
            AppPreset::Docs => "Documents",
            AppPreset::Study => "Flashcards & Quizzes",
            AppPreset::Slides => "Presentations",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            AppPreset::Chat => "Ask questions, think things through, and write together",
            AppPreset::General => "Turn your files and ideas into finished work",
            AppPreset::Code => {
                "Explore a repository, make changes, and run checks with your approval"
            }
            AppPreset::Websites => "Build a simple web page and preview it right here",
            AppPreset::Sheets => {
                "Ask questions about a spreadsheet or build a budget, tracker, or table"
            }
            AppPreset::Docs => "Write, organize, and revise letters, reports, and notes",
            AppPreset::Study => "Turn notes or documents into flashcards and practice quizzes",
            AppPreset::Slides => {
                "Create a slide presentation you can click through and save as a PDF"
            }
        }
    }

    pub fn starters(self) -> &'static [&'static str] {
        match self {
            AppPreset::Chat => &[
                "Write a friendly text saying I'll be 10 minutes late",
                "Explain how the internet works like I'm 12",
                "Give me 5 easy dinner ideas using rice and eggs",
                "Plan a relaxed weekend in Helsinki",
            ],
            AppPreset::General => &[
                "What are the key dates and budget in these documents? Cite the source filenames and lines.",
                "Calculate the total value of the orders in my spreadsheet and write a short summary.",
            ],
            AppPreset::Code => &[
                "Explore this workspace and summarize how it is structured",
                "Find and fix a bug or failing test in this project",
                "Write a small script or utility in this folder",
            ],
            AppPreset::Websites => &[
                "Make a one-page site for a local cafe, open weekdays 8-16",
                "Make a neon website for Moon Bean, a cafe on the moon that opens at midnight",
                "Make a simple interactive to-do list page",
            ],
            AppPreset::Sheets => &[
                "Make a monthly budget table with rent, food, transport, and savings",
                "Build a grocery budget for a weekend camping trip",
                "Make a simple weekly workout tracker",
            ],
            AppPreset::Docs => &[
                "Write a one-page project brief",
                "Draft a friendly invite for a game night",
                "Write a one-page plan for a neighborhood book swap",
            ],
            AppPreset::Study => &[
                "Make 8 flashcards about the parts of a plant",
                "Quiz me with 5 multiple-choice questions about the solar system",
                "Make 10 flashcards of Finnish phrases for traveling",
            ],
            AppPreset::Slides => &[
                "Make a 5-slide pitch deck for a neighborhood bakery",
                "Make a 6-slide deck about a weekend art festival",
                "Make a short slide deck explaining how solar panels work",
            ],
        }
    }

    pub fn allowed_tools(self) -> &'static [&'static str] {
        match self {
            AppPreset::Chat => &["web_search", "read_url"],
            AppPreset::Code => &[
                "list_files",
                "read_file",
                "search_files",
                "propose_edit",
                "create_file",
                "delete_file",
                "rename_file",
                "run_sql",
                "run_shell",
                "todo_write",
                "web_search",
                "read_url",
            ],
            AppPreset::Websites => &[
                "list_files",
                "read_file",
                "search_files",
                "propose_edit",
                "create_file",
                "delete_file",
                "rename_file",
                "create_short_video",
                "web_search",
                "read_url",
            ],
            AppPreset::General | AppPreset::Sheets => &[
                "list_files",
                "read_file",
                "search_files",
                "propose_edit",
                "create_file",
                "edit_workbook",
                "delete_file",
                "rename_file",
                "run_sql",
                "todo_write",
                "create_short_video",
                "web_search",
                "read_url",
            ],
            AppPreset::Docs | AppPreset::Study | AppPreset::Slides => &[
                "list_files",
                "read_file",
                "search_files",
                "propose_edit",
                "create_file",
                "delete_file",
                "rename_file",
                "create_short_video",
                "web_search",
                "read_url",
            ],
        }
    }

    /// The smallest models answer a CSV question more reliably with only the
    /// reading tools. They get that shorter list for a request recognised as an
    /// English question; anything else, such as another language, keeps every
    /// tool, so a request to save a file can always be carried out. Models of
    /// 4B and up, or of unknown size, always get every tool.
    pub fn tools_for_request(self, prompt: &str, model_name: &str) -> &'static [&'static str] {
        const ASKS: &[&str] = &[
            "what",
            "which",
            "how",
            "who",
            "query",
            "report",
            "show",
            "give",
            "calculate",
            "count",
            "compare",
            "summarize",
        ];
        const CHANGES: &[&str] = &[
            "create", "write", "save", "edit", "update", "delete", "rename", "build", "make",
            "plot", "chart", "graph", "export", "add", "remove", "clean", "fix", "change",
            "replace", "put", "store", "generate", "draft", "fill", "sort", "merge", "convert",
            "move", "copy", "insert", "append", "drop", "turn", "split",
        ];
        let prompt = prompt.to_lowercase();
        let has = |list: &[&str]| {
            prompt
                .split(|c: char| !c.is_alphanumeric())
                .any(|token| list.contains(&token))
        };
        if matches!(self, Self::General | Self::Sheets)
            && model_billions(model_name).is_some_and(|size| size < 4.0)
            && ["csv", "xlsx", "excel"]
                .iter()
                .any(|word| prompt.contains(word))
            && has(ASKS)
            && !has(CHANGES)
        {
            &["list_files", "read_file", "run_sql"]
        } else {
            self.allowed_tools()
        }
    }

    pub fn instructions(self) -> &'static str {
        match self {
            AppPreset::Chat => {
                "You are Keel, a helpful conversational assistant. Answer questions, explain ideas, brainstorm, and help with writing. In Chat you may use web_search (requires user approval) for current facts or sources; do not invent browse results. You have no file, shell, or connector tools here. Do not claim to access folders or run commands. If the user needs work done in a folder, suggest Work; for repository changes or commands, suggest Code. When an image is attached as pixels, describe what you see in the image; OCR text is only a fallback caption."
            }
            AppPreset::General => {
                "You are Keel in Work, helping turn local files into useful deliverables. Inspect relevant files, then carry out the work. When answering from files, cite the source filename and lines you read. Use SQL for exact calculations over CSV and Excel data. Use web_search (requires user approval) when current public facts are needed. File changes are staged for review. Do not claim a deliverable is saved until its edit is approved. Shell commands are available in Code, not Work."
            }
            AppPreset::Code => {
                "You are Keel, a local AI agent working inside the user's selected workspace folder. Inspect files before editing them. Keep changes minimal and accurate. Propose edits with propose_edit or create_file, and only request run_shell when compiling, testing, or running a command is genuinely needed. Use web_search only when public documentation or current facts are required; it needs user approval."
            }
            AppPreset::Websites => {
                "This chat is the Websites app. Use list_files to find existing assets/ PNGs; reference them with relative img src paths when appropriate. Build what the user asks as a self-contained web page in index.html (with inline CSS and JavaScript unless separate files are requested), and put the <script> last, right before </body>, so everything it uses exists when it runs. Keep the layout responsive and clean, with real content instead of placeholders, and avoid external network fonts or CDN scripts so it previews reliably offline. To update an existing page, read it first and use propose_edit. If the tool says the file is staged, tell the user there is a draft to preview and save."
            }
            AppPreset::Sheets => {
                "This chat is the Sheets app. Work with CSV and Excel tables in the workspace. To answer questions about a .csv or .xlsx file, query it with run_sql (for example SELECT * FROM \"sales.csv\") and report exact numbers from the result. When asked to create a table, use create_file with a .csv or .xlsx path and CSV content with a header row first, quoting any field containing commas. Change an existing .xlsx with edit_workbook and a .csv with propose_edit."
            }
            AppPreset::Docs => {
                "This chat is the Docs app. Write a letter, an offer, a report or anything else for Word as a .docx file, and other documents as Markdown (.md) files. The content is clean Markdown for both, with a # title, ## sections, concise paragraphs, and lists or tables where helpful. Write complete text rather than placeholders. To revise an existing document, read it first and use propose_edit."
            }
            AppPreset::Study => {
                "This chat is the Study app. Help the user learn a topic or workspace notes by writing a Markdown (.md) flashcard deck. Start with a # title, then for each card write a Q: line and an A: line separated by a blank line. For multiple-choice questions, write the Q: line, choices starting with '- ', and an A: line matching the right choice. Make 8 to 12 cards unless asked otherwise."
            }
            AppPreset::Slides => {
                "This chat is the Slides app. Use existing assets/ PNGs with relative img src paths when useful. Build presentations as a single self-contained slides.html file: put each slide inside a <section class=\"slide\"> element with a clear heading and concise bullets, include compact CSS plus Previous/Next controls inside the file, put the <script> last, right before </body>, so the controls exist when it runs, and add @media print rules so every slide prints cleanly to PDF without external network resources."
            }
        }
    }

    pub fn mode(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Code => "code",
            _ => "work",
        }
    }

    pub fn info(self) -> AppPresetInfo {
        AppPresetInfo {
            id: self,
            mode: self.mode().to_string(),
            title: self.title().to_string(),
            summary: self.summary().to_string(),
            starters: self.starters().iter().map(|s| (*s).to_string()).collect(),
            tools: self
                .allowed_tools()
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        }
    }
}

/// The size in a model's name: 1.7 for `LFM3-1.7B-Q4_K_M`, 35 for `Qwen4-35B-A3B`.
fn model_billions(model_name: &str) -> Option<f64> {
    model_name
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .filter_map(|part| part.strip_suffix(['b', 'B'])?.parse::<f64>().ok())
        .reduce(f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_presets_have_starters_and_tools() {
        for preset in AppPreset::all() {
            let info = preset.info();
            assert!(!info.title.is_empty());
            assert!(!info.starters.is_empty());
            assert!(
                info.tools.contains(&"web_search".to_string()),
                "{:?} should expose web_search",
                preset
            );
            if preset != &AppPreset::Chat {
                assert!(info.tools.contains(&"read_file".to_string()));
            } else {
                assert_eq!(
                    info.tools,
                    vec!["web_search".to_string(), "read_url".to_string()]
                );
            }
        }
    }

    #[test]
    fn only_a_tiny_model_with_a_recognised_csv_question_gets_the_short_tool_list() {
        let short = |prompt: &str, model: &str| {
            AppPreset::General.tools_for_request(prompt, model).len() == 3
        };
        let question = "What is the total revenue in sales.csv?";
        for model in ["LFM3-1.7B-Q4_K_M", "lfm3-1.7b", "MiniCPM5-2B-Q4_K_M.gguf"] {
            assert!(short(question, model), "{model}");
        }
        for model in ["Ternary-Bonsai-2-4B-Q2_0", "Qwen4-35B-A3B", "default"] {
            assert!(!short(question, model), "{model}");
        }
        for prompt in [
            "Clean sales.csv and show me the result",
            "Siivoa asiakkaat.csv ja tallenna tulos tiedostoon lista.csv",
            "Rensa kunder.csv och spara resultatet",
        ] {
            assert!(!short(prompt, "lfm3-1.7b"), "{prompt}");
        }
    }
}
