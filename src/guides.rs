//! How to do the usual things (0.4.10): one list, `monitor/guides.json`, for
//! the page **How to** (`/guides`) and for the agents' tool `find_docs`. Each
//! says what it is for, a snippet when one helps, and its page in the
//! repository, which has the rest.

use serde_json::{json, Value};

const GUIDES: &str = include_str!("monitor/guides.json");
/// Where the pages are read: the repository's own, on `main`.
const PAGES: &str = "https://github.com/nailtongomes/shutup-and-run/blob/main/";
/// Guides given whole for one question.
const BEST: usize = 3;

/// Every guide, with its addresses whole.
pub(crate) fn all() -> Vec<Value> {
    let mut guides: Vec<Value> = serde_json::from_str(GUIDES).expect("guides.json");
    for guide in &mut guides {
        for lang in ["en", "pt"] {
            let page = guide["page"][lang].as_str().unwrap_or("").to_string();
            guide["page"][lang] = json!(format!("{PAGES}{page}"));
        }
    }
    guides
}

/// Lowercase and without the accents Portuguese has.
pub(crate) fn folded(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' => 'a',
            'é' | 'ê' => 'e',
            'í' => 'i',
            'ó' | 'ô' | 'õ' => 'o',
            'ú' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// The guides for a few words, the closest first; with none, or for words no
/// guide has, the names of all.
pub(crate) fn find(about: &str) -> Value {
    let about = folded(about);
    let words: Vec<&str> = about
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() > 2)
        .collect();
    let guides = all();
    let mut found: Vec<(usize, &Value)> = guides
        .iter()
        .map(|g| {
            let names = folded(&format!("{} {} {}", g["id"], g["title"], g["words"]));
            let rest = folded(&g["what"].to_string());
            let score = words
                .iter()
                .map(|w| 3 * usize::from(names.contains(w)) + usize::from(rest.contains(w)))
                .sum();
            (score, g)
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    if found.is_empty() {
        let list: Vec<Value> = guides
            .iter()
            .map(|g| json!({"id": g["id"], "title": g["title"], "page": g["page"]}))
            .collect();
        return json!({"guides": list, "note": "Ask again with a few of these words for the snippet."});
    }
    let best: Vec<Value> = found
        .into_iter()
        .take(BEST)
        .map(|(_, g)| {
            let mut g = g.clone();
            g.as_object_mut().expect("a guide").remove("words");
            g
        })
        .collect();
    json!({"guides": best, "note": "PANEL in a snippet is the address of this panel. The page has the rest."})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub's address of a heading.
    fn slug(heading: &str) -> String {
        heading
            .trim_start_matches('#')
            .trim()
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
            .map(|c| if c == ' ' { '-' } else { c })
            .collect()
    }

    #[test]
    fn every_guide_leads_to_a_page_and_a_heading_that_exist() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut ids = std::collections::HashSet::new();
        for guide in serde_json::from_str::<Vec<Value>>(GUIDES).unwrap() {
            assert!(ids.insert(guide["id"].to_string()), "{guide}");
            for lang in ["en", "pt"] {
                for field in ["title", "what"] {
                    assert!(guide[field][lang].is_string(), "{field} {lang}: {guide}");
                }
                let page = guide["page"][lang].as_str().unwrap();
                let (file, heading) = page.split_once('#').unwrap_or((page, ""));
                let text = std::fs::read_to_string(root.join(file)).expect(page);
                assert!(
                    heading.is_empty()
                        || text
                            .lines()
                            .any(|l| l.starts_with('#') && slug(l) == heading),
                    "{page}"
                );
            }
        }
    }

    #[test]
    fn a_question_finds_its_guide_in_both_languages() {
        for (about, id) in [
            ("run a small python script", "run-script"),
            ("rodar um script python na frota", "run-script"),
            ("threads do meu notebook", "run-batch"),
            ("repetir toda noite", "repeat"),
            ("link do cliente", "client-link"),
            ("agente de operações", "operations"),
            ("did the robot run, send the log", "operations"),
            ("atualização dos servidores", "update"),
            ("configurar o caddy para os micro apps", "apps-proxy"),
            ("nginx websocket apps", "apps-nginx"),
            ("cloudflared ingress apps", "apps-tunnel"),
            ("agente publicar micro app", "apps-agent"),
        ] {
            let found = find(about);
            assert_eq!(found["guides"][0]["id"], id, "{about}: {found}");
            assert!(found["guides"][0]["page"]["pt"]
                .as_str()
                .unwrap()
                .starts_with("https://github.com/"));
        }
        let list = find("");
        assert!(list["guides"].as_array().unwrap().len() > 8);
        assert!(list["guides"][0].get("snippet").is_none());
    }
}
