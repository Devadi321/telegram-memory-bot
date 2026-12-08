//! telegram-memory-bot — your vector-memory-brain, on Telegram.
//!
//! The n8n-free way (option 3): no workflow tool, no server framework.
//! Just a Rust binary that long-polls Telegram and calls the brain.
//!
//!   You (phone)  ⇄  Telegram  ⇄  this bot  ⇄  vector-memory-brain
//!
//! What it answers:
//!   remember <text>     store a memory ("remember Anand owes me 800 rupees")
//!   <anything else>     recall — it searches the brain and answers
//!   /start, /help       what it can do
//!   /stats              how many memories, index shape
//!   /list               newest memories
//!   /forget <id>        delete one memory
//!
//! Locked to one Telegram user id (yours, 946473817) — anyone else is
//! silently ignored. Token from MEMORY_BOT_TOKEN env, or bot-config.json
//! next to the binary: {"telegram_token": "..."} (never share that file).
//!
//!   MEMORY_BOT_TOKEN=xxx telegram-memory-bot run
//!   telegram-memory-bot --selftest     # no Telegram needed, fake updates

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::Duration;

const OWNER_ID: i64 = 946473817;
const TG_API: &str = "https://api.telegram.org";
const MAX_REPLY_CHARS: usize = 4000;

const HELP: &str = "🧠 Memory bot — your second brain on Telegram.\n\n\
Just type a question and I'll search my memory:\n\
  how much does Anand owe me?\n\
  what phone should I buy?\n\n\
To save something:\n\
  remember <text>\n\
  e.g. remember Anand paid back 400 rupees\n\n\
Commands:\n\
  /stats — how many memories I hold\n\
  /list — newest memories\n\
  /forget <id> — delete one memory";

// ------------------------------------------------------------------ tiny JSON
/// Unescape one JSON string body (the part after the opening quote).
fn json_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('/') => out.push('/'),
                Some('u') => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if let Ok(n) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(n) {
                            out.push(ch);
                        }
                    }
                }
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            },
            c => out.push(c),
        }
    }
    out
}

/// Find `"key": <number>` (first occurrence at or after `from`) and parse it.
fn json_number_at(s: &str, key: &str, from: usize) -> Option<i64> {
    let pat = format!("\"{}\":", key);
    let pos = s[from..].find(&pat)? + from + pat.len();
    let rest = s[pos..].trim_start();
    let mut end = 0;
    for (i, c) in rest.char_indices() {
        if c.is_ascii_digit() || (i == 0 && c == '-') {
            end = i + 1;
        } else {
            break;
        }
    }
    rest[..end].parse().ok()
}

/// Find `"key": "..."` (first occurrence at or after `from`), unescaped.
fn json_string_at(s: &str, key: &str, from: usize) -> Option<String> {
    let pat = format!("\"{}\":", key);
    let pos = s[from..].find(&pat)? + from + pat.len();
    let rest = s[pos..].trim_start();
    if !rest.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(json_unescape(&out)),
            '\\' => {
                out.push('\\');
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            }
            c => out.push(c),
        }
    }
    None
}

fn json_bool(s: &str, key: &str) -> Option<bool> {
    let pat = format!("\"{}\":", key);
    let pos = s.find(&pat)? + pat.len();
    let rest = s[pos..].trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

// ------------------------------------------------------------------ curl
fn curl_output(args: &[String]) -> Option<String> {
    let out = Command::new("curl").args(args).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

fn tg_url(token: &str, method: &str) -> String {
    format!("{}/bot{}/{}", TG_API, token, method)
}

fn tg_send(token: &str, chat_id: i64, text: &str) -> bool {
    if token.is_empty() || chat_id == 0 {
        return false;
    }
    // Telegram caps a message at 4096 chars; send in chunks if needed.
    let mut ok = true;
    let chars: Vec<char> = text.chars().collect();
    for chunk in chars.chunks(MAX_REPLY_CHARS) {
        let part: String = chunk.iter().collect();
        let r = curl_output(&[
            "-s".to_string(),
            "-X".to_string(),
            "POST".to_string(),
            tg_url(token, "sendMessage"),
            "--data-urlencode".to_string(),
            format!("chat_id={}", chat_id),
            "--data-urlencode".to_string(),
            format!("text={}", part),
            "--data-urlencode".to_string(),
            "disable_web_page_preview=true".to_string(),
        ]);
        let good = r
            .as_ref()
            .and_then(|s| json_bool(s, "ok"))
            .unwrap_or(false);
        ok = ok && good;
    }
    ok
}

// ------------------------------------------------------------------ brain
struct Brain {
    bin: Option<PathBuf>,
    db: PathBuf,
}

fn resolve_brain() -> Brain {
    let mut bin: Option<PathBuf> = None;
    if let Ok(p) = env::var("VECMEM_BIN") {
        let pb = PathBuf::from(&p);
        if pb.exists() {
            bin = Some(pb);
        }
    }
    if bin.is_none() {
        if let Ok(exe) = env::current_exe() {
            let cand = exe
                .parent()
                .map(|d| d.join("../../../vector-memory-brain/target/release/vector-memory-brain"));
            if let Some(c) = cand {
                if c.exists() {
                    bin = Some(c);
                }
            }
        }
    }
    let db = if let Ok(d) = env::var("VECMEM_DB") {
        PathBuf::from(d)
    } else if let Some(b) = &bin {
        b.ancestors()
            .nth(3)
            .map(|p| p.join("memories.db"))
            .unwrap_or_else(|| PathBuf::from("memories.db"))
    } else {
        PathBuf::from("memories.db")
    };
    Brain { bin, db }
}

fn brain_run(brain: &Brain, args: &[&str]) -> Result<String, String> {
    let Some(bin) = &brain.bin else {
        return Err("memory brain not built yet — build vector-memory-brain first".to_string());
    };
    let mut full: Vec<String> = vec!["--db".to_string(), brain.db.to_string_lossy().to_string()];
    full.extend(args.iter().map(|s| s.to_string()));
    let out = Command::new(bin)
        .args(&full)
        .output()
        .map_err(|e| format!("could not run brain: {}", e))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() && stdout.trim().is_empty() {
        return Err(format!(
            "brain failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(stdout)
}

// ------------------------------------------------------------------ handling
/// One incoming text message -> the reply text (None = ignore silently).
/// Pure logic, no network — this is what --selftest and the unit tests use.
fn handle_text(brain: &Brain, text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_lowercase();
    if lower == "/start" || lower == "/help" {
        return Some(HELP.to_string());
    }
    if lower == "/stats" {
        return Some(match brain_run(brain, &["stats"]) {
            Ok(o) => o.trim().to_string(),
            Err(e) => e,
        });
    }
    if lower == "/list" {
        return Some(match brain_run(brain, &["list"]) {
            Ok(o) => {
                // /list can be long; keep the newest 10 lines + count line.
                let lines: Vec<&str> = o.lines().collect();
                if lines.len() > 11 {
                    let mut kept = lines[lines.len() - 11..].to_vec();
                    kept.insert(0, "(newest 10)");
                    kept.join("\n")
                } else {
                    o.trim().to_string()
                }
            }
            Err(e) => e,
        });
    }
    if lower == "/forget" || lower.starts_with("/forget ") || lower.starts_with("forget ") {
        let id_part = t
            .trim_start_matches("/forget")
            .trim_start_matches("forget")
            .trim();
        let Some(id) = id_part.split_whitespace().next() else {
            return Some("usage: /forget <id>  (see /list for ids)".to_string());
        };
        return Some(match brain_run(brain, &["forget", id]) {
            Ok(o) => o.trim().to_string(),
            Err(e) => e,
        });
    }
    // remember <text>  |  /remember <text>  |  remember: <text>
    if lower == "remember" || lower == "/remember" || lower == "remember:" {
        return Some("remember what? Send: remember <something>".to_string());
    }
    let remember_body = if lower.starts_with("/remember ") {
        Some(t[10..].trim())
    } else if lower.starts_with("remember:") {
        Some(t[9..].trim())
    } else if lower.starts_with("remember ") {
        Some(t[9..].trim())
    } else {
        None
    };
    if let Some(body) = remember_body {
        if body.is_empty() {
            return Some("remember what? Send: remember <something>".to_string());
        }
        return Some(match brain_run(brain, &["remember", body]) {
            Ok(o) => format!("✅ {}", o.trim()),
            Err(e) => e,
        });
    }
    // Anything else is a question: recall.
    match brain_run(brain, &["recall", "-n", "3", t]) {
        Ok(o) => {
            let body = o.trim();
            if body.contains("no memories yet") {
                Some("I don't remember anything yet. Send: remember <something> to save your first memory.".to_string())
            } else {
                // The recall header already says what was asked; keep it short.
                let mut lines = body.lines();
                let _header = lines.next();
                let hits: Vec<&str> = lines.collect();
                // Every hit scored exactly 0.0000 = no shared words at all.
                if !hits.is_empty() && hits.iter().all(|h| h.contains("[0.0000]")) {
                    Some(format!(
                        "I don't remember anything about \"{}\".\nSend: remember <the fact> to save it.",
                        t
                    ))
                } else {
                    Some(format!("🧠 {}", body))
                }
            }
        }
        Err(e) => Some(e),
    }
}

// ------------------------------------------------------------------ updates
struct Update {
    id: i64,
    chat_id: i64,
    from_id: i64,
    text: Option<String>,
}

/// Split a getUpdates response into updates. Only "message" objects with
/// a text field produce a text; everything else is skipped by the caller.
fn parse_updates(body: &str) -> Vec<Update> {
    let mut out = Vec::new();
    let mut search_from = 0;
    while let Some(pos) = body[search_from..].find("\"update_id\":") {
        let base = search_from + pos;
        let Some(id) = json_number_at(body, "update_id", base) else {
            break;
        };
        // Next update starts here (or end of body) — this update's slice.
        let next = body[base + 1..]
            .find("\"update_id\":")
            .map(|p| base + 1 + p)
            .unwrap_or(body.len());
        let slice = &body[base..next];
        // Only plain messages: find "message":{ ... } (not edited_message etc).
        let mut upd = Update {
            id,
            chat_id: 0,
            from_id: 0,
            text: None,
        };
        if let Some(mpos) = slice.find("\"message\":{") {
            let mbase = mpos + "\"message\":".len();
            upd.chat_id = json_number_at(slice, "id", mbase)
                .and_then(|_| {
                    // chat id lives inside "chat":{"id":N} — search after "chat":
                    slice[mbase..]
                        .find("\"chat\":{")
                        .and_then(|c| json_number_at(slice, "id", mbase + c))
                })
                .unwrap_or(0);
            upd.from_id = slice[mbase..]
                .find("\"from\":{")
                .and_then(|f| json_number_at(slice, "id", mbase + f))
                .unwrap_or(0);
            upd.text = json_string_at(slice, "text", mbase);
        }
        out.push(upd);
        search_from = next;
    }
    out
}

// ------------------------------------------------------------------ token
fn load_token() -> Option<String> {
    if let Ok(t) = env::var("MEMORY_BOT_TOKEN") {
        if !t.trim().is_empty() {
            return Some(t.trim().to_string());
        }
    }
    // bot-config.json next to the binary (or cwd): {"telegram_token": "..."}
    for cand in [
        env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("bot-config.json"))),
        Some(PathBuf::from("bot-config.json")),
    ] {
        if let Some(p) = cand {
            if let Ok(content) = fs::read_to_string(&p) {
                if let Some(t) = json_string_at(&content, "telegram_token", 0) {
                    if !t.trim().is_empty() {
                        return Some(t);
                    }
                }
            }
        }
    }
    None
}

// ------------------------------------------------------------------ run loop
fn run_loop(token: &str, brain: &Brain) {
    println!("🧠 telegram-memory-bot running — locked to user {}. Ctrl-C to stop.", OWNER_ID);
    let mut offset: i64 = 0;
    loop {
        let url = format!(
            "{}?offset={}&timeout=30",
            tg_url(token, "getUpdates"),
            offset
        );
        let resp = curl_output(&["-s".to_string(), "--max-time".to_string(), "40".to_string(), url]);
        let Some(body) = resp else {
            eprintln!("getUpdates failed (no response) — retrying in 5s");
            thread::sleep(Duration::from_secs(5));
            continue;
        };
        if json_bool(&body, "ok") != Some(true) {
            eprintln!(
                "getUpdates error: {} — retrying in 5s",
                body.chars().take(200).collect::<String>()
            );
            thread::sleep(Duration::from_secs(5));
            continue;
        }
        for upd in parse_updates(&body) {
            offset = offset.max(upd.id + 1);
            if upd.from_id != OWNER_ID {
                continue; // not you — ignore silently
            }
            let Some(text) = upd.text else { continue };
            if text.trim().is_empty() {
                continue;
            }
            println!("📩 {}", text.chars().take(120).collect::<String>());
            if let Some(reply) = handle_text(brain, &text) {
                let sent = tg_send(token, upd.chat_id, &reply);
                println!("   reply sent: {}", sent);
            }
        }
    }
}

// ------------------------------------------------------------------ selftest
fn selftest(brain: &Brain) {
    println!("🧪 selftest — fake Telegram updates, no network, no token needed.");
    // Use a throwaway database so the test memory never pollutes the real brain.
    let dir = env::temp_dir().join(format!("membot-selftest-{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    let test_brain = Brain {
        bin: brain.bin.clone(),
        db: dir.join("mem.db"),
    };
    let _ = brain_run(&test_brain, &["remember", "Anand owes me 800 rupees"]);
    let _ = brain_run(&test_brain, &["remember", "Adithyan wants a phone with 512GB storage"]);
    let samples = [
        r#"{"update_id":1,"message":{"message_id":1,"from":{"id":946473817,"first_name":"Adithyan"},"chat":{"id":946473817},"text":"/start"}}"#,
        r#"{"update_id":2,"message":{"message_id":2,"from":{"id":946473817},"chat":{"id":946473817},"text":"remember test fact: the bot works"}}"#,
        r#"{"update_id":3,"message":{"message_id":3,"from":{"id":946473817},"chat":{"id":946473817},"text":"how much does Anand owe me?"}}"#,
        r#"{"update_id":4,"message":{"message_id":4,"from":{"id":999,"first_name":"Stranger"},"chat":{"id":999},"text":"how much does Anand owe?"}}"#,
        r#"{"update_id":5,"message":{"message_id":5,"from":{"id":946473817},"chat":{"id":946473817},"text":"/stats"}}"#,
    ];
    let mut passed = 0;
    let mut total = 0;
    for sample in samples {
        total += 1;
        let body = format!("{{\"ok\":true,\"result\":[{}]}}", sample);
        for upd in parse_updates(&body) {
            println!("\nupdate #{} from={} text={:?}", upd.id, upd.from_id, upd.text);
            if upd.from_id != OWNER_ID {
                println!("  → ignored (not owner) ✓");
                passed += 1;
                continue;
            }
            match upd.text.as_deref().and_then(|t| handle_text(&test_brain, t)) {
                Some(reply) => {
                    println!("  → reply:\n{}", reply.lines().take(6).collect::<Vec<_>>().join("\n"));
                    passed += 1;
                }
                None => println!("  → no reply"),
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
    println!("\nselftest: {}/{} updates handled (temp brain deleted, real brain untouched)", passed, total);
}

fn usage() -> ! {
    eprintln!("telegram-memory-bot — your brain, on Telegram (std Rust, no n8n)");
    eprintln!();
    eprintln!("  MEMORY_BOT_TOKEN=xxx telegram-memory-bot run");
    eprintln!("  telegram-memory-bot --selftest     fake updates, no Telegram needed");
    eprintln!();
    eprintln!("Get a token: Telegram → @BotFather → /newbot → paste the token:");
    eprintln!("  export MEMORY_BOT_TOKEN=<token>");
    eprintln!("Or save bot-config.json next to the binary:");
    eprintln!("  {{\"telegram_token\": \"<token>\"}}");
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let brain = resolve_brain();
    if args.iter().any(|a| a == "--selftest") {
        selftest(&brain);
        return;
    }
    if args.iter().any(|a| a == "run") || args.is_empty() {
        let Some(token) = load_token() else {
            eprintln!("no bot token found.");
            usage();
        };
        run_loop(&token, &brain);
        return;
    }
    usage();
}

// ------------------------------------------------------------------ tests
#[cfg(test)]
mod tests {
    use super::*;

    fn test_brain() -> (Brain, PathBuf) {
        let dir = env::temp_dir().join(format!("membot-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let db = dir.join("mem.db");
        // Point at the real brain binary via sibling path if it exists.
        let bin = env::current_exe()
            .ok()
            .and_then(|e| {
                e.parent().map(|d| {
                    d.join("../../../vector-memory-brain/target/release/vector-memory-brain")
                })
            })
            .filter(|p| p.exists());
        (
            Brain {
                bin,
                db: db.clone(),
            },
            dir,
        )
    }

    #[test]
    fn json_helpers_roundtrip() {
        let raw = "say \"hi\"\nnew line \\ back";
        // Hand-escaped JSON (the escape direction lives in the test).
        let body = "{\"message\":{\"content\":\"say \\\"hi\\\"\\nnew line \\\\ back\"}}";
        assert_eq!(json_string_at(body, "content", 0).unwrap(), raw);
        assert_eq!(json_number_at("{\"update_id\": 123}", "update_id", 0), Some(123));
        assert_eq!(json_bool("{\"ok\":true}", "ok"), Some(true));
        assert_eq!(json_bool("{\"ok\":false}", "ok"), Some(false));
    }

    #[test]
    fn parse_updates_message_and_stranger() {
        let body = r#"{"ok":true,"result":[
          {"update_id":10,"message":{"message_id":1,"from":{"id":946473817},"chat":{"id":946473817},"text":"hello there"}},
          {"update_id":11,"message":{"message_id":2,"from":{"id":123},"chat":{"id":123},"text":"hi"}}
        ]}"#;
        let ups = parse_updates(body);
        assert_eq!(ups.len(), 2);
        assert_eq!(ups[0].id, 10);
        assert_eq!(ups[0].chat_id, 946473817);
        assert_eq!(ups[0].from_id, 946473817);
        assert_eq!(ups[0].text.as_deref(), Some("hello there"));
        assert_eq!(ups[1].from_id, 123);
    }

    #[test]
    fn handle_start_and_empty() {
        let (brain, dir) = test_brain();
        assert!(handle_text(&brain, "/start").unwrap().contains("second brain"));
        assert!(handle_text(&brain, "   ").is_none());
        assert!(handle_text(&brain, "/forget").unwrap().contains("usage"));
        assert!(handle_text(&brain, "remember").unwrap().contains("remember what?"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remember_and_recall_roundtrip() {
        let (brain, dir) = test_brain();
        if brain.bin.is_none() {
            eprintln!("brain binary not built — skipping live roundtrip");
            return;
        }
        let reply = handle_text(&brain, "remember membot test: the answer is 42").unwrap();
        assert!(reply.contains("remembered"), "reply was: {}", reply);
        let reply = handle_text(&brain, "what is the answer?").unwrap();
        assert!(reply.contains("42"), "reply was: {}", reply);
        let stats = handle_text(&brain, "/stats").unwrap();
        assert!(stats.contains("memories:"), "stats was: {}", stats);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recall_with_no_memories_is_helpful() {
        let (brain, dir) = test_brain();
        if brain.bin.is_none() {
            return;
        }
        let reply = handle_text(&brain, "something nobody ever said").unwrap();
        assert!(
            reply.contains("don't remember"),
            "reply was: {}",
            reply
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
