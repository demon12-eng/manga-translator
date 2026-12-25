//! Named sets of per-stage choices, stored as TOML.

use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use mt_backends::{netgate, onnx::Device, secrets, translate::PromptStyle};
use serde::{Deserialize, Serialize};

/// Languages the app can read pages in, with the OCR model for each.
pub const SOURCE_LANGS: &[(&str, &str)] = &[
    ("ja", "manga-ocr"),
    ("zh", "ppocr-v6-small"),
    ("zh-hant", "ppocr-v6-small"),
    ("en", "ppocr-v6-small"),
    ("ko", "ppocr-korean"),
    ("es", "ppocr-latin"),
    ("fr", "ppocr-latin"),
    ("de", "ppocr-latin"),
    ("it", "ppocr-latin"),
    ("pt", "ppocr-latin"),
    ("pl", "ppocr-latin"),
    ("nl", "ppocr-latin"),
    ("id", "ppocr-latin"),
    ("ru", "ppocr-cyrillic"),
    ("uk", "ppocr-cyrillic"),
];

const STARTERS: &[&str] = &[
    include_str!("../../../profiles/local-gpu.toml"),
    include_str!("../../../profiles/local-cpu.toml"),
    include_str!("../../../profiles/cloud-translation.toml"),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub source_lang: String,
    pub target_lang: String,
    /// Refuses every connection that leaves this machine.
    pub local_only: bool,
    pub reading_order: ReadingOrder,
    pub detect: Detect,
    pub ocr: Ocr,
    pub translate: Translate,
    pub inpaint: Inpaint,
    pub typeset: Typeset,
    pub import: Import,
    pub style: StyleRules,
    pub review: Review,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            name: "Untitled".into(),
            source_lang: "ja".into(),
            target_lang: "en".into(),
            local_only: true,
            reading_order: ReadingOrder::default(),
            detect: Detect::default(),
            ocr: Ocr::default(),
            translate: Translate::default(),
            inpaint: Inpaint::default(),
            typeset: Typeset::default(),
            import: Import::default(),
            style: StyleRules::default(),
            review: Review::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadingOrder {
    /// Manga.
    #[default]
    RightToLeft,
    /// Western comics and webtoons.
    LeftToRight,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Detect {
    /// A registry ID, or the full path of your own `.onnx` file.
    pub model: String,
    pub mask_model: String,
    pub device: Device,
    /// Detections scored below this are ignored (0 to 1).
    pub threshold: f32,
}

impl Default for Detect {
    fn default() -> Self {
        Self {
            model: "comic-text-and-bubble-detector".into(),
            mask_model: "comic-text-detector".into(),
            device: Device::Auto,
            threshold: 0.4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ocr {
    pub model: String,
    pub device: Device,
}

impl Default for Ocr {
    fn default() -> Self {
        Self { model: "manga-ocr".into(), device: Device::Auto }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranslateBackend {
    /// The app starts and stops its own server.
    LlamaServer,
    /// Ollama, LM Studio, OpenRouter, OpenAI and others.
    OpenaiCompat,
    Anthropic,
    Gemini,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Translate {
    /// Off for people who translate themselves: comic pages are read and
    /// cleaned, and only lines typed by hand are lettered. Books ignore it.
    #[serde(skip_serializing_if = "is_true")]
    pub enabled: bool,
    pub backend: TranslateBackend,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Where the key is kept, never the key itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_ref: Option<String>,
    /// Overrides the registry's choice, for your own models.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_style: Option<PromptStyle>,
    pub pages_per_request: u32,
    pub include_page_image: bool,
    /// Earlier pages sent as context.
    pub context_pages: u32,
    pub temperature: f32,
    /// Requests at the same time, for cloud providers.
    pub concurrency: u32,
    pub use_gpu: bool,
    /// Context window for the bundled server, in tokens.
    pub context_tokens: u32,
}

fn is_true(b: &bool) -> bool {
    *b
}

impl Default for Translate {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: TranslateBackend::LlamaServer,
            model: "plamo-3-translate-8b-q4_k_m".into(),
            base_url: None,
            api_key_ref: None,
            prompt_style: None,
            pages_per_request: 1,
            include_page_image: false,
            context_pages: 1,
            temperature: 0.2,
            concurrency: 4,
            use_gpu: true,
            context_tokens: 8192,
        }
    }
}

impl Translate {
    /// The host this backend sends text to, or `None` if it stays here.
    pub fn remote_host(&self) -> Result<Option<String>> {
        let url = match (self.backend, &self.base_url) {
            (TranslateBackend::LlamaServer, _) => return Ok(None),
            (TranslateBackend::OpenaiCompat, None) => bail!("Set the server address (base_url) for this backend."),
            (_, Some(u)) => u.clone(),
            (TranslateBackend::Anthropic, None) => "https://api.anthropic.com".into(),
            (TranslateBackend::Gemini, None) => "https://generativelanguage.googleapis.com".into(),
        };
        let url: url::Url = url.parse().with_context(|| format!("`{url}` is not a valid address"))?;
        Ok((!netgate::is_loopback(&url)).then(|| netgate::host_label(&url)))
    }
}

/// The second model of the optional story check. Whether the check runs at
/// all is the app's setting, not the profile's. It needs a llama.cpp server on
/// this computer: the bundled one, or one the user runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Review {
    pub backend: TranslateBackend,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub use_gpu: bool,
    pub context_tokens: u32,
}

impl Default for Review {
    fn default() -> Self {
        Self {
            backend: TranslateBackend::LlamaServer,
            model: "gemma-4-12b-it-qat-q4_0".into(),
            base_url: None,
            use_gpu: true,
            context_tokens: 8192,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Inpaint {
    pub model: String,
    pub device: Device,
    pub mask_dilate_px: u32,
}

impl Default for Inpaint {
    fn default() -> Self {
        Self { model: "lama-manga".into(), device: Device::Auto, mask_dilate_px: 4 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Typeset {
    /// Speech bubbles.
    pub font: String,
    /// Lines the original letters larger than the page's other dialogue.
    /// Empty: the dialogue font.
    pub shout_font: String,
    /// Replaced sound effects.
    pub sfx_font: String,
    /// Text outside speech bubbles: narration boxes, side text and notes
    /// beside sound effects. Empty: the dialogue font.
    pub box_font: String,
    pub bold: bool,
    /// Comic lettering is traditionally all capitals.
    pub uppercase: bool,
    pub min_size_pt: f32,
    pub max_size_pt: f32,
}

impl Default for Typeset {
    fn default() -> Self {
        Self {
            font: "Comic Neue".into(),
            shout_font: "Bangers".into(),
            sfx_font: "Bangers".into(),
            box_font: String::new(),
            bold: true,
            uppercase: true,
            min_size_pt: 8.0,
            max_size_pt: 28.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Slicing {
    #[default]
    Auto,
    On,
    Off,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Import {
    pub denoise: bool,
    pub descreen: bool,
    /// Pages narrower than this are enlarged to it; 0 turns it off.
    pub upscale_below_px: u32,
    pub slice_long_strips: Slicing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Honorifics {
    #[default]
    Keep,
    Adapt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SfxPolicy {
    Leave,
    #[default]
    Annotate,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StyleRules {
    pub honorifics: Honorifics,
    pub sfx: SfxPolicy,
}

impl Profile {
    /// The OCR model for the source language. Japanese uses the profile's
    /// choice; every other language has one reader.
    /// Comic pages can be read in this profile's source language.
    pub fn check_readable(&self) -> Result<()> {
        ensure!(
            SOURCE_LANGS.iter().any(|(l, _)| *l == self.source_lang),
            "Comic pages in `{}` cannot be read yet. Supported: {}.",
            self.source_lang,
            SOURCE_LANGS.iter().map(|(l, _)| *l).collect::<Vec<_>>().join(", ")
        );
        Ok(())
    }

    pub fn ocr_model(&self) -> String {
        match SOURCE_LANGS.iter().find(|(l, _)| *l == self.source_lang) {
            Some((_, m)) if self.source_lang != "ja" => m.to_string(),
            _ => self.ocr.model.clone(),
        }
    }

    /// This profile with the story check's model as its translation model, so
    /// both are opened, and kept local, by the same code.
    pub fn for_review(&self) -> Self {
        let r = self.review.clone();
        let translate = Translate {
            backend: r.backend,
            model: r.model,
            base_url: r.base_url,
            prompt_style: Some(PromptStyle::Json),
            use_gpu: r.use_gpu,
            // The requests are cut to fit this much.
            context_tokens: r.context_tokens.max(8192),
            ..Default::default()
        };
        Self { translate, ..self.clone() }
    }

    pub fn parse(s: &str) -> Result<Self> {
        let p: Self = toml::from_str(s)?;
        p.validate()?;
        Ok(p)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(!self.name.trim().is_empty(), "The profile needs a name.");
        ensure!(crate::project::valid_lang(&self.source_lang), "`{}` is not a language code.", self.source_lang);
        ensure!(crate::project::valid_lang(&self.target_lang), "`{}` is not a language code.", self.target_lang);
        if let Some(h) = self.translate.remote_host()? {
            ensure!(
                !self.local_only,
                "Local-only mode is on, but translation is set to {h}. Turn local-only off or choose a local backend."
            );
        }
        ensure!(
            matches!(self.review.backend, TranslateBackend::LlamaServer | TranslateBackend::OpenaiCompat)
                && self.for_review().translate.remote_host().context("Story check")?.is_none(),
            "The story check runs on this computer only: choose the built-in server, or a llama.cpp server on this computer."
        );
        if let Some(r) = &self.translate.api_key_ref {
            // The value itself is not repeated, in case it is a key.
            ensure!(
                secrets::is_reference(r),
                "api_key_ref must name a stored key, such as keychain:manga-translator/anthropic, not the key itself."
            );
        }
        ensure!(!self.translate.model.trim().is_empty(), "Choose a translation model.");
        ensure!(!self.review.model.trim().is_empty(), "Choose a model for the story check.");
        let t = &self.typeset;
        ensure!(t.min_size_pt >= 3.0 && t.max_size_pt >= t.min_size_pt, "Check the minimum and maximum text size.");
        ensure!((0.05..=0.95).contains(&self.detect.threshold), "The detection threshold must be between 0.05 and 0.95.");
        ensure!((1..=20).contains(&self.translate.pages_per_request), "pages_per_request must be between 1 and 20.");
        ensure!((1..=32).contains(&self.translate.concurrency), "concurrency must be between 1 and 32.");
        ensure!(self.inpaint.mask_dilate_px <= 40, "mask_dilate_px must be 40 or less.");
        Ok(())
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).expect("profiles serialize")
    }
}

/// The user's profiles plus the starters that ship with the app.
pub struct ProfileStore {
    dir: PathBuf,
}

fn file_name(name: &str) -> String {
    let s: String = name.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
    let s: Vec<&str> = s.split('-').filter(|p| !p.is_empty()).collect();
    format!("{}.toml", if s.is_empty() { "profile".into() } else { s.join("-") })
}

impl ProfileStore {
    pub fn new(home: &Path) -> Self {
        Self { dir: home.join("profiles") }
    }

    pub fn starters() -> Vec<Profile> {
        STARTERS.iter().map(|s| Profile::parse(s).expect("starter profiles are valid")).collect()
    }

    /// Saved profiles first; a starter is hidden once one of the same name is saved.
    pub fn list(&self) -> Vec<Profile> {
        let mut v: Vec<Profile> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "toml"))
            .filter_map(|e| match std::fs::read_to_string(e.path()).map_err(Into::into).and_then(|s| Profile::parse(&s)) {
                Ok(p) => Some(p),
                Err(err) => {
                    tracing::warn!("{} was skipped: {err:#}", e.path().display());
                    None
                }
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        for s in Self::starters() {
            if !v.iter().any(|p| p.name == s.name) {
                v.push(s);
            }
        }
        v
    }

    /// By name, file name without extension, or path to a `.toml` file.
    pub fn find(&self, name: &str) -> Result<Profile> {
        if name.ends_with(".toml") {
            return Profile::parse(&std::fs::read_to_string(name).with_context(|| name.to_string())?);
        }
        let want = file_name(name);
        self.list()
            .into_iter()
            .find(|p| p.name.eq_ignore_ascii_case(name) || file_name(&p.name) == want)
            .with_context(|| format!("There is no profile called `{name}`. `mtl profiles` lists them."))
    }

    pub fn save(&self, p: &Profile) -> Result<()> {
        p.validate()?;
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.dir.join(file_name(&p.name)), p.to_toml())?;
        Ok(())
    }

    pub fn delete(&self, name: &str) -> Result<()> {
        let f = self.dir.join(file_name(name));
        ensure!(f.is_file(), "`{name}` is a starter profile and cannot be deleted.");
        std::fs::remove_file(f)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starters_are_valid_and_round_trip() {
        let s = ProfileStore::starters();
        assert_eq!(s.len(), 3);
        for p in &s {
            assert_eq!(&Profile::parse(&p.to_toml()).unwrap(), p);
        }
        assert_eq!(s.iter().filter(|p| p.local_only).count(), 2);
    }

    #[test]
    fn local_only_refuses_remote_backends() {
        let mut p = ProfileStore::starters().pop().unwrap();
        assert!(!p.local_only);
        p.local_only = true;
        assert!(p.validate().unwrap_err().to_string().contains("api.anthropic.com"));
        p.translate.backend = TranslateBackend::OpenaiCompat;
        p.translate.base_url = Some("http://127.0.0.1:11434".into());
        assert!(p.validate().is_ok());
        p.translate.base_url = Some("http://192.168.0.9:11434".into());
        assert!(p.validate().is_err());
    }

    #[test]
    fn the_story_check_runs_on_this_computer_only() {
        // A profile from before the check existed.
        let old = Profile::default().to_toml();
        let old = &old[..old.find("[review]").unwrap()];
        let mut p = Profile::parse(old).unwrap();
        assert_eq!(p, Profile::default());
        assert_eq!(p.for_review().translate.model, "gemma-4-12b-it-qat-q4_0");
        p.review.backend = TranslateBackend::OpenaiCompat;
        assert!(p.validate().is_err(), "an address is needed");
        p.review.base_url = Some("http://127.0.0.1:1234/v1".into());
        assert!(p.validate().is_ok());
        assert_eq!(Profile::parse(&p.to_toml()).unwrap(), p);
        p.local_only = false;
        p.review.base_url = Some("https://example.com/v1".into());
        assert!(p.validate().unwrap_err().to_string().contains("this computer only"));
        p.review = Review { backend: TranslateBackend::Anthropic, ..Default::default() };
        assert!(p.validate().unwrap_err().to_string().contains("this computer only"));
        // From a test build, with settings that are gone.
        let early = format!("{old}\n[review]\nmodel = \"m\"\ntemperature = 0.2\napi_key_ref = \"keychain:a/b\"\n");
        assert_eq!(Profile::parse(&early).unwrap().review.model, "m");
    }

    #[test]
    fn a_pasted_key_is_refused_without_repeating_it() {
        let mut p = Profile::default();
        p.translate.api_key_ref = Some("sk-secret-value".into());
        let e = p.validate().unwrap_err().to_string();
        assert!(e.contains("api_key_ref") && !e.contains("sk-secret"));
    }
}
