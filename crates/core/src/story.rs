//! The optional story check. The translator often gets who is meant wrong
//! where the original leaves it out. A second model reads the story, opens
//! every word of the translation that names a person, and fills it in from the
//! original without knowing what stood there. Where it comes to someone else,
//! the user gets a suggestion. Nothing here changes a translation by itself.
//!
//! - Prompts: `prompts/story-*.system.md`.
//! - Who is who: `story/notes.rs`.
//! - The words that are opened, and swapping them: `story/words.rs`.
//! - The requests about one unit: `story/check.rs`.
//! - The rules that decide what is shown: `story/verdict.rs`.
//! - Kept replies: `story/ask.rs`. Tables: `story/store.rs`.
//! - The run: `story/run.rs`.

mod ask;
mod check;
pub mod grammar;
mod notes;
pub mod run;
pub mod store;
pub mod verdict;
pub mod words;

use mt_backends::translate::Character;
use serde::{Deserialize, Serialize};

pub use notes::{keep_marks, merge};
pub use run::{StoryEvent, StoryOptions, StoryState, StorySummary};
pub use store::{StoryProject, Suggestion};

/// One line of text: a speech bubble or a paragraph.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Line {
    pub id: i64,
    pub source: String,
    /// The current translation; empty if there is none.
    pub current: String,
    /// Typed by the user, so it is never checked.
    pub edited: bool,
    /// Position in its unit as the user sees it, from 1.
    pub number: usize,
}

impl Line {
    pub fn is_checked(&self) -> bool {
        !self.edited && !self.current.trim().is_empty()
    }
}

/// Lines that are asked about together: a page, or some paragraphs of a chapter.
#[derive(Debug, Clone, Default)]
pub struct Unit {
    pub id: i64,
    /// Page or chapter number, for the user.
    pub label: i64,
    pub lines: Vec<Line>,
}

/// What the user or a model wrote about the story. It belongs to the book, not
/// to a target language.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notes {
    pub summary: String,
    /// Pasted by the user; read when the notes are drafted.
    pub synopsis: String,
    /// The summary is a model's and the user has not touched it.
    pub summary_drafted: bool,
    /// When notes were last drafted; empty if never.
    pub drafted_at: String,
}

/// Notes as a model wrote them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Draft {
    pub summary: String,
    pub characters: Vec<Character>,
}

/// What a request carries besides the lines.
#[derive(Debug, Clone, Default)]
pub struct Brief {
    pub notes: Notes,
    pub characters: Vec<Character>,
    /// A novel rather than a comic.
    pub prose: bool,
}
