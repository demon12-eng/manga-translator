//! Asking the second model. Every reply is kept with the project, so stopping,
//! reopening and later changes ask only what was not asked before.

use mt_backends::{
    chat::{Chat, ChatRequest, Msg, Reply},
    translate::parse_object,
    BackendError, Result,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

use super::store::StoryProject;
use crate::util::sha256;

/// Raised when kept replies can no longer be read the same way.
const VERSION: u32 = 1;

/// Asks for one unit, or for the notes (unit 0).
pub struct Asker<'a> {
    /// `None`: only kept replies are used, and anything else is an error.
    pub chat: Option<&'a dyn Chat>,
    pub project: &'a dyn StoryProject,
    pub unit: i64,
    pub lang: &'a str,
    /// The unit's inputs; replies kept for other inputs are dropped later.
    pub hash: &'a str,
    /// Which model and server.
    pub model: &'a str,
}

impl Asker<'_> {
    /// What `read` makes of the reply; that is also what is kept.
    pub async fn ask<T, F>(&self, req: &ChatRequest, read: F) -> Result<T>
    where
        T: Serialize + DeserializeOwned + Send,
        F: Fn(&Reply) -> Result<T> + Send + Sync,
    {
        let text: Vec<&str> = req.messages.iter().map(|m| m.text.as_str()).collect();
        let key = json!([VERSION, self.model, req.system, text, req.grammar, req.max_tokens]);
        let key = sha256(key.to_string().as_bytes());
        if let Some(t) = self.project.kept_reply(&key, self.hash)?.and_then(|s| serde_json::from_str(&s).ok()) {
            return Ok(t);
        }
        let chat = self.chat.ok_or_else(|| BackendError::Other("Not asked yet.".into()))?;
        let t = read(&chat.reply(req).await?)?;
        let kept = serde_json::to_string(&t).map_err(|e| BackendError::Other(e.to_string()))?;
        self.project.keep_reply(&key, self.unit, self.lang, self.hash, &kept)?;
        Ok(t)
    }

    /// A reply in JSON with the fields of `shape`, in their order. `None` if
    /// it was no use; at temperature 0, asking again would not help.
    pub async fn json<T>(&self, system: &str, user: String, shape: &[(&str, Shape<'_>)], max_tokens: u32) -> Result<Option<T>>
    where
        T: Serialize + DeserializeOwned + Send,
    {
        let req = ChatRequest { grammar: Some(json_grammar(shape)), ..request(system, user, max_tokens) };
        let read = |r: &Reply| {
            if r.cut {
                return Err(BackendError::BadReply("the reply was cut off at the length limit".into()));
            }
            let v = Value::Object(parse_object(&r.text)?);
            serde_json::from_value(v).map_err(|e| BackendError::BadReply(e.to_string()))
        };
        match self.ask(&req, read).await {
            Ok(t) => Ok(Some(t)),
            Err(e @ (BackendError::BadReply(_) | BackendError::Refused(_))) => {
                tracing::warn!("story check: {e}");
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

pub fn request(system: &str, user: String, max_tokens: u32) -> ChatRequest {
    ChatRequest {
        system: Some(system.trim().into()),
        messages: vec![Msg::user(user)],
        max_tokens,
        temperature: Some(0.0),
        no_thinking: true,
        ..Default::default()
    }
}

/// What a field of a JSON reply holds.
pub enum Shape<'a> {
    Text,
    OneOf(Vec<&'a str>),
    List(Vec<(&'a str, Shape<'a>)>),
}

/// A grammar for a JSON object. A JSON schema would do the same, but this
/// app's JSON objects are sorted by key, and the order matters here: a model
/// asked for its reason first must also write it first.
pub fn json_grammar(shape: &[(&str, Shape)]) -> String {
    // The same rules llama.cpp makes of a schema.
    format!(
        "root ::= {}\n{}",
        object(shape),
        r#"string ::= "\"" char* "\"" space
char ::= [^"\\\x7F\x00-\x1F] | [\\] (["\\bfnrt] | "u" [0-9a-fA-F]{4})
space ::= | " " | "\n"{1,2} [ \t]{0,20}"#
    )
}

fn object(fields: &[(&str, Shape)]) -> String {
    let v: Vec<String> =
        fields.iter().map(|(name, s)| format!("{} space \":\" space {}", quoted(name), value(s))).collect();
    format!("\"{{\" space {} \"}}\" space", v.join(" \",\" space "))
}

fn value(s: &Shape) -> String {
    match s {
        Shape::Text => "string".into(),
        Shape::OneOf(v) => format!("({}) space", v.iter().map(|x| quoted(x)).collect::<Vec<_>>().join(" | ")),
        Shape::List(fields) => {
            let o = object(fields);
            format!("\"[\" space ({o} (\",\" space {o})*)? \"]\" space")
        }
    }
}

/// A JSON string as a grammar literal.
fn quoted(s: &str) -> String {
    literal(&json!(s).to_string())
}

/// Text the reply must hold as it is.
pub fn literal(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grammar_keeps_the_order_of_the_fields() {
        let g = json_grammar(&[("reason", Shape::Text), ("choice", Shape::OneOf(vec!["A", "a \"b\""]))]);
        let root = r#"root ::= "{" space "\"reason\"" space ":" space string "," space "\"choice\"" space ":" space ("\"A\"" | "\"a \\\"b\\\"\"") space "}" space"#;
        assert_eq!(g.lines().next().unwrap(), root);
        let g = json_grammar(&[("people", Shape::List(vec![("name", Shape::Text)]))]);
        assert!(g.contains(r#""[" space ("{" space "\"name\"" space ":" space string "}" space ("," space "{" space"#), "{g}");
    }
}
