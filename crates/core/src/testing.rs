//! A stand-in for a chat server on this computer.

use std::{
    io::{BufRead, BufReader, Read, Write},
    sync::{Arc, Mutex},
};

use serde_json::{json, Value};

/// Requests a server received, in order.
pub type Seen = Arc<Mutex<Vec<Value>>>;

/// Starts a server that answers each request with what `reply` makes of its
/// body. Returns its address and the requests it gets.
pub fn chat_server(reply: impl Fn(&Value) -> String + Send + 'static) -> (String, Seen) {
    raw_server(move |v| {
        let text = reply(v);
        let mut choice = json!({"message": {"content": text}, "finish_reason": "stop"});
        if v["logprobs"] == true {
            choice["logprobs"] = json!({"content": logprobs(&text)});
        }
        (200, json!({"choices": [choice]}))
    })
}

/// Every word and every other character as a token the model was sure of.
fn logprobs(text: &str) -> Vec<Value> {
    let in_word = |c: char| c.is_alphanumeric() || c == '\'';
    let mut tokens: Vec<String> = Vec::new();
    let mut last = ' ';
    for c in text.chars() {
        match tokens.last_mut().filter(|_| in_word(c) && in_word(last)) {
            Some(t) => t.push(c),
            None => tokens.push(c.into()),
        }
        last = c;
    }
    let one = |t: &String| json!({"token": t, "logprob": 0.0, "top_logprobs": [{"token": t, "logprob": 0.0}]});
    tokens.iter().map(one).collect()
}

/// A server that answers with a status and a JSON body.
pub fn raw_server(reply: impl Fn(&Value) -> (u16, Value) + Send + 'static) -> (String, Seen) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let seen = Seen::default();
    let s2 = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut len = 0;
            loop {
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let v: Value = serde_json::from_slice(&body).unwrap();
            s2.lock().unwrap().push(v.clone());
            let (status, out) = reply(&v);
            let out = out.to_string();
            let _ = write!(s, "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
        }
    });
    (url, seen)
}

/// The text of a request's last message.
pub fn user(v: &Value) -> &str {
    v["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()
}

/// The text of a request's first message.
pub fn system(v: &Value) -> &str {
    v["messages"][0]["content"].as_str().unwrap_or_default()
}
