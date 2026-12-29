//! The render board (S342, his rulings 11-02: one render job = one card; the board lives
//! in Composer; a card that reaches the house renders and files to /curate without him).
//!
//! A port of the web board's disk half (`app/api/board/route.ts` GET and the local POST,
//! plus `sendToRender` in `app/page.tsx`). The app only READS lanes: the house moves the
//! cards (`pl-curves-gallery/scripts/refresh/composer_jobs.py` writes `state.json`, the
//! render queue writes progress). The one thing it writes is a new job file.

use crate::emit::{civil_stamp, derive_graph};
use crate::types::{Asset, GraphNode, Piece, Shot};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;

pub const LANES: [(&str, &str, &str); 6] = [
    ("sent", "Sent", "The card is written; the house has not picked it up yet."),
    ("rendering", "Rendering", "In the render queue, one job at a time."),
    ("rendered", "Mixing", "Rendered; the bed goes on and the word check runs."),
    ("filed", "Filed", "On /curate, unmarked. Rule it there."),
    ("ruled", "Ruled", "You marked it: keep, maybe or cut."),
    ("failed", "Failed", "The render or the mix stopped. The note says why."),
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Card {
    pub id: String,
    pub piece: String,
    pub shot: String,
    pub look: String,
    /// The pen path's folder: its finished drawing is the card's picture until a frame exists.
    pub path: Option<String>,
    pub bed: Option<String>,
    pub created: String,
    pub lane: String,
    pub progress: Option<String>,
    pub file: Option<String>,
    pub note: Option<String>,
    pub at: Option<String>,
    /// His /curate mark (keep, maybe, cut), written by the house loop when the card moves to Ruled.
    pub taste: Option<String>,
    /// The render before the bed is on it; the filed clip is found from `file`.
    pub clip: Option<String>,
    /// Where the card came from, so it can open its own nodes. Only cards sent from this app carry it.
    pub piece_file: Option<String>,
    pub shot_id: Option<String>,
}

fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(|x| x.as_str()).map(str::to_string)
}

/// Every card on disk, newest first. A missing folder is an error the caller shows; a
/// missing state or queue file is normal (no card has moved yet) and reads as empty.
pub fn read_cards(jobs_dir: &Path, queue_path: &Path) -> Result<Vec<Card>, String> {
    let dir = std::fs::read_dir(jobs_dir).map_err(|e| format!("cannot read {}: {e}", jobs_dir.display()))?;
    let read_json = |p: &Path| std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let state = read_json(&jobs_dir.join("state.json")).unwrap_or(Value::Null);
    let mut queue: HashMap<String, Value> = HashMap::new();
    if let Some(q) = read_json(queue_path) {
        for j in q.get("jobs").and_then(|j| j.as_array()).into_iter().flatten() {
            if let Some(name) = j.get("name").and_then(|n| n.as_str()) {
                queue.insert(name.to_string(), j.clone());
            }
        }
    }
    let mut cards = Vec::new();
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".json") || name == "state.json" {
            continue;
        }
        // A half-written or foreign file is skipped, not fatal: one bad card must not blank the board.
        let Some(job) = read_json(&entry.path()) else { continue };
        let Some(id) = text(job.get("id")) else { continue };
        let st = state.get(&id).cloned().unwrap_or(Value::Null);
        let q = st.get("queue_name").and_then(|n| n.as_str()).and_then(|n| queue.get(n));
        let count = |v: Option<&Value>, none: &str| v.map(|x| x.to_string()).unwrap_or_else(|| none.to_string());
        cards.push(Card {
            piece: text(job.get("piece")).unwrap_or_default(),
            shot: text(job.get("shot")).unwrap_or_default(),
            look: text(job.pointer("/render/look")).unwrap_or_default(),
            path: text(job.pointer("/render/path_dir")),
            bed: text(job.pointer("/bed/track")),
            created: text(job.get("created")).unwrap_or_default(),
            lane: text(st.get("lane")).unwrap_or_else(|| "sent".into()),
            progress: match q {
                Some(q) => Some(format!("{}/{}", count(q.get("frames"), "0"), count(q.get("total"), "?"))),
                None => text(st.get("progress")),
            },
            file: text(st.get("file")),
            note: text(st.get("note")).or_else(|| q.and_then(|q| text(q.get("note")))),
            at: text(st.get("at")),
            taste: text(st.get("taste")),
            clip: text(st.get("mp4")),
            piece_file: text(job.pointer("/composer/piece_file")),
            shot_id: text(job.pointer("/composer/shot")),
            id,
        });
    }
    cards.sort_by(|a, b| b.created.cmp(&a.created));
    Ok(cards)
}

/// The job a shot makes: one tracer render, an optional bed, and the card's words. Refuses
/// with the reason when the graph cannot make a card, so a click never writes half a job.
pub fn job_for(piece: &Piece, shot: &Shot, by_id: &HashMap<String, Asset>, epoch_secs: i64) -> Result<Value, String> {
    let derived;
    let nodes: &[GraphNode] = match &shot.nodes {
        Some(n) if !n.is_empty() => n,
        _ => {
            derived = derive_graph(shot, by_id);
            &derived
        }
    };
    let find = |op: &str| nodes.iter().find(|n| n.op == op);
    let (Some(tr), Some(fc)) = (find("tracer_render"), find("file_to_curate")) else {
        return Err("this shot needs a Tracer Render node and a File to /curate node before it can be sent".into());
    };
    let arg = |n: &GraphNode, k: &str| n.args.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let path_asset = arg(tr, "source").and_then(|id| by_id.get(&id)).ok_or("the Tracer Render node is not wired to a path (a tracer job)")?;
    // Same guard as the web door: a path that climbs out or carries shell characters is refused.
    if path_asset.path.contains("/..") || path_asset.path.contains("\\..") || path_asset.path.chars().any(|c| "<>\"|?*".contains(c)) {
        return Err(format!("bad path: {}", path_asset.path));
    }
    let look = arg(tr, "look").unwrap_or_else(|| "velvet".into());
    let title = if shot.title.trim().is_empty() { shot.id.clone() } else { shot.title.clone() };
    let mut render = Map::new();
    render.insert("look".into(), json!(look));
    render.insert("path_dir".into(), json!(path_asset.path));
    if let Some(seed) = tr.args.get("seed").and_then(|s| s.as_f64()).filter(|s| *s != 0.0) {
        render.insert("seed".into(), json!(seed as i64));
    }
    let bed = find("bed").and_then(|b| arg(b, "track")).and_then(|id| by_id.get(&id)).map(|t| json!({ "track": t.path }));
    let card: Map<String, Value> = fc
        .args
        .iter()
        .filter(|(k, _)| k.as_str() != "source")
        .map(|(k, v)| (k.clone(), json!(v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))))
        .collect();
    // "2026-11-03 06:42 PT" (UTC digits, the house's label) → the same id shape the web door writes.
    let stamp = civil_stamp(epoch_secs);
    let minute: String = stamp.chars().take(16).filter(|c| c.is_ascii_digit()).collect();
    let id: String = format!("{minute}-{look}-{title}").chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    let created = format!("{}T{}:{:02}.000Z", &stamp[..10], &stamp[11..16], epoch_secs.rem_euclid(60));
    Ok(json!({ "id": id, "piece": piece.piece, "shot": title, "created": created, "render": render, "bed": bed, "card": card }))
}

/// Write the job where the house's loop looks. Never overwrites: two cards in one minute
/// with the same look and title would silently replace a queued job.
pub fn write_job(jobs_dir: &Path, job: &Value) -> Result<String, String> {
    let id = job.get("id").and_then(|i| i.as_str()).filter(|i| !i.is_empty()).ok_or("the job has no id")?;
    std::fs::create_dir_all(jobs_dir).map_err(|e| e.to_string())?;
    let path = jobs_dir.join(format!("{id}.json"));
    if path.exists() {
        return Err(format!("a card named {id} already exists; wait a minute or rename the shot"));
    }
    let body = serde_json::to_string_pretty(job).map_err(|e| e.to_string())?;
    std::fs::write(&path, body).map_err(|e| e.to_string())?;
    Ok(id.to_string())
}

/// "4 min ago" from a UTC stamp like `2026-12-29T04:56:37.000Z`. An age needs no time zone, so a card never shows
/// tomorrow's date at 9 PM the way the raw stamp did. `None` when the stamp is not that shape.
pub fn age(iso: &str, now_secs: i64) -> Option<String> {
    let n = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi) = (n(11..13)?, n(14..16)?);
    // days from civil (Howard Hinnant), the inverse of emit::civil_stamp
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let mins = (now_secs - (days * 86_400 + h * 3600 + mi * 60)) / 60;
    Some(match mins {
        i64::MIN..=0 => "just now".into(),
        1..=89 => format!("{mins} min ago"),
        90..=2879 => format!("{} hours ago", mins / 60),
        _ => format!("{} days ago", mins / 1440),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_shows_its_age_not_a_utc_clock() {
        // 2026-12-29T04:56:00Z is epoch 1798520160 (the first card sent from this app)
        assert_eq!(age("2026-12-29T04:56:37.000Z", 1_798_520_160 + 240).as_deref(), Some("4 min ago"));
        assert_eq!(age("2026-12-29T04:56:37.000Z", 1_798_520_160 + 3 * 86_400).as_deref(), Some("3 days ago"));
        assert_eq!(age("2026-12-29 04:56", 1_798_520_160 + 7200).as_deref(), Some("2 hours ago"));
        assert_eq!(age("soon", 0), None);
    }

    fn asset(id: &str, kind: &str, path: &str) -> Asset {
        serde_json::from_value(json!({ "id": id, "kind": kind, "name": id, "path": path })).unwrap()
    }

    fn world() -> HashMap<String, Asset> {
        [asset("p1", "path", r"C:\dev\pl-tracers-hf\favs\job-1"), asset("a1", "audio", r"C:\sounds\bed.wav")]
            .into_iter()
            .map(|a| (a.id.clone(), a))
            .collect()
    }

    fn shot(nodes: Value) -> Shot {
        serde_json::from_value(json!({ "id": "shot_01", "title": "comp 10 velvet", "duration": 30, "sourceIds": ["p1", "a1"], "nodes": nodes })).unwrap()
    }

    fn full() -> Value {
        json!([
            { "op": "tracer_render", "out": "m_trace", "args": { "source": "p1", "look": "velvet", "seed": 342 } },
            { "op": "bed", "out": "m_bed", "args": { "source": "m_trace", "track": "a1", "tail": 6 } },
            { "op": "file_to_curate", "args": { "source": "m_bed", "kind": "traced, music", "medium": "paint" } }
        ])
    }

    #[test]
    fn a_shot_with_a_tracer_and_a_card_makes_the_job_the_house_reads() {
        let piece = Piece { piece: "first card".into(), ..Piece::default() };
        // 2026-11-03 06:42:36 UTC
        let job = job_for(&piece, &shot(full()), &world(), 1_793_688_156).unwrap();
        assert_eq!(job["id"], "202611030642-velvet-comp10velvet");
        assert_eq!(job["created"], "2026-11-03T06:42:36.000Z");
        assert_eq!(job["render"], json!({ "look": "velvet", "path_dir": r"C:\dev\pl-tracers-hf\favs\job-1", "seed": 342 }));
        assert_eq!(job["bed"], json!({ "track": r"C:\sounds\bed.wav" }));
        assert_eq!(job["card"], json!({ "kind": "traced, music", "medium": "paint" }), "the wire is not a card word");
    }

    #[test]
    fn a_shot_without_a_card_node_is_refused_and_no_bed_is_null() {
        let piece = Piece::default();
        let no_card = json!([{ "op": "tracer_render", "out": "m_trace", "args": { "source": "p1", "look": "chalk" } }]);
        assert!(job_for(&piece, &shot(no_card), &world(), 0).is_err());
        let no_bed = json!([
            { "op": "tracer_render", "out": "m_trace", "args": { "source": "p1", "look": "chalk" } },
            { "op": "file_to_curate", "args": { "source": "m_trace" } }
        ]);
        let job = job_for(&piece, &shot(no_bed), &world(), 0).unwrap();
        assert!(job["bed"].is_null());
        assert!(job["render"].get("seed").is_none());
        let unwired = json!([
            { "op": "tracer_render", "out": "m_trace", "args": { "source": "gone", "look": "chalk" } },
            { "op": "file_to_curate", "args": { "source": "m_trace" } }
        ]);
        assert!(job_for(&piece, &shot(unwired), &world(), 0).is_err());
    }

    #[test]
    fn the_board_reads_lanes_and_progress_and_a_job_is_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("plc-board-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let piece = Piece { piece: "p".into(), ..Piece::default() };
        let job = job_for(&piece, &shot(full()), &world(), 1_793_688_156).unwrap();
        let id = write_job(&dir, &job).unwrap();
        assert!(write_job(&dir, &job).is_err(), "the same card twice is refused");
        let queue = dir.join("queue.json");

        let cards = read_cards(&dir, &queue).unwrap();
        assert_eq!((cards.len(), cards[0].lane.as_str()), (1, "sent"), "no state yet means Sent");

        std::fs::write(dir.join("state.json"), json!({ &id: { "lane": "rendering", "queue_name": "composer x" } }).to_string()).unwrap();
        std::fs::write(&queue, json!({ "jobs": [{ "name": "composer x", "frames": 40, "total": 832 }] }).to_string()).unwrap();
        std::fs::write(dir.join("broken.json"), "{ not json").unwrap();
        let cards = read_cards(&dir, &queue).unwrap();
        assert_eq!(cards.len(), 1, "a broken file is skipped");
        assert_eq!((cards[0].lane.as_str(), cards[0].progress.as_deref()), ("rendering", Some("40/832")));
        assert_eq!(cards[0].bed.as_deref(), Some(r"C:\sounds\bed.wav"));

        std::fs::write(dir.join("state.json"), json!({ &id: { "lane": "ruled", "taste": "keep", "file": "x-00.mp4" } }).to_string()).unwrap();
        let cards = read_cards(&dir, &queue).unwrap();
        assert_eq!((cards[0].lane.as_str(), cards[0].taste.as_deref()), ("ruled", Some("keep")), "his mark rides on the card");

        assert!(read_cards(&dir.join("nope"), &queue).is_err(), "a missing folder says so");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
