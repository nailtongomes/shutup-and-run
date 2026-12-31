//! Python apps from GitHub (1.6.0, asked for by the owner): the panel
//! fetches a repository's code and sends it to the app's server
//! (`crate::apps`), which starts it. A private one is read with a key the
//! owner made for that account, kept here in a private file, never shown
//! again and never sent to a server or an agent.
//!
//! The accounts named here are also the only ones an agent may publish
//! from (`app_tools.rs`): code of a stranger does not run because a page
//! told an agent to.

use super::apps::Refusal;
use super::*;
use crate::apps::part_ok;
use futures_util::StreamExt;
use std::collections::BTreeMap;

const FILE: &str = "web-code.json";
const GITHUB: &str = "https://api.github.com";
const WAIT: Duration = Duration::from_secs(60);
pub(super) const MAX_ACCOUNTS: usize = 20;
/// What GitHub said of a version is asked again after this long.
const LATELY_SECS: i64 = 3600;
/// Repositories looked at for one page, and how long one may take.
const MOST_LOOKED: usize = 20;
const LOOK_WAIT: Duration = Duration::from_secs(10);

/// By account, in lower case: its key, empty where it needs none.
pub(super) type Accounts = BTreeMap<String, String>;

pub(super) struct Code {
    accounts: Mutex<Accounts>,
    /// The commit of a version, as the page writes it, and when GitHub said
    /// it; none, it did not say (1.8.0).
    lately: Mutex<HashMap<String, (i64, Option<String>)>>,
    /// Another in a test.
    api: Mutex<String>,
    /// A pack is held in memory on its way: one at a time.
    one: tokio::sync::Semaphore,
}

/// `acme/pdf`, a version of it and a folder in it.
#[derive(Debug, PartialEq)]
pub(super) struct Repo {
    pub(super) account: String,
    name: String,
    /// Empty: its main branch.
    version: String,
    folder: String,
}

impl Repo {
    /// `acme/pdf`, `acme/pdf@v2`, or the address of its page or of a folder
    /// of it, as the browser shows it.
    pub(super) fn parse(text: &str) -> Option<Repo> {
        let text = text.trim().split(['?', '#']).next()?.trim_end_matches('/');
        let page = ["https://github.com/", "github.com/"]
            .iter()
            .find_map(|start| text.strip_prefix(start));
        let (path, version) = match page.unwrap_or(text).split_once('@') {
            Some((path, version)) => (path, version),
            None => (page.unwrap_or(text), ""),
        };
        let mut parts = path.split('/');
        let (account, name) = (parts.next()?, parts.next()?);
        let name = name.strip_suffix(".git").unwrap_or(name);
        let mut version = version.to_string();
        let mut folder = Vec::new();
        match parts.next() {
            None => {}
            Some("tree") if page.is_some() && version.is_empty() => {
                version = parts.next()?.to_string();
                folder = parts.collect();
            }
            Some(_) => return None,
        }
        let version_ok = version.is_empty()
            || (version.len() <= 200 && version.split('/').all(part_ok) && !version.contains(".."));
        (part_ok(account) && part_ok(name) && version_ok && folder.iter().all(|f| part_ok(f))).then(
            || Repo {
                account: account.to_string(),
                name: name.to_string(),
                version,
                folder: folder.join("/"),
            },
        )
    }

    /// As the server keeps it and the page shows it: what [`Repo::parse`]
    /// takes, so that a new version is asked for with the same words.
    fn said(&self) -> String {
        let Repo {
            account,
            name,
            version,
            folder,
        } = self;
        match (version.is_empty(), folder.is_empty()) {
            (true, _) => format!("{account}/{name}"),
            (_, true) => format!("{account}/{name}@{version}"),
            _ => format!("github.com/{account}/{name}/tree/{version}/{folder}"),
        }
    }
}

fn no(status: StatusCode, code: &'static str, why: impl Into<String>) -> Refusal {
    (status, code, why.into())
}

impl Code {
    pub(super) fn open(dir: &Path) -> Code {
        let path = dir.join(FILE);
        let accounts = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("web panel: {FILE}: {e}: put aside as {FILE}.bad");
                let _ = std::fs::rename(&path, dir.join(format!("{FILE}.bad")));
                Accounts::default()
            }),
            Err(_) => Accounts::default(),
        };
        Code {
            accounts: Mutex::new(accounts),
            lately: Mutex::default(),
            api: Mutex::new(GITHUB.into()),
            one: tokio::sync::Semaphore::new(1),
        }
    }

    pub(super) fn knows(&self, account: &str) -> bool {
        let accounts = self.accounts.lock().expect("accounts");
        accounts.contains_key(&account.to_ascii_lowercase())
    }

    pub(super) fn names(&self) -> Vec<String> {
        let accounts = self.accounts.lock().expect("accounts");
        accounts.keys().cloned().collect()
    }

    /// What the page shows: whether there is a key, never the key.
    pub(super) fn shown(&self) -> Value {
        let accounts = self.accounts.lock().expect("accounts");
        accounts
            .iter()
            .map(|(name, key)| json!({"name": name, "key": !key.is_empty()}))
            .collect()
    }

    /// Every account and its key, for a snapshot.
    pub(super) fn all(&self) -> Accounts {
        self.accounts.lock().expect("accounts").clone()
    }

    pub(super) fn keep(&self, dir: &Path, next: Accounts) -> Result<(), String> {
        let mut accounts = self.accounts.lock().expect("accounts");
        let text = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
        write_private(dir, FILE, &(text + "\n"))?;
        *accounts = next;
        // What an account did not reach it may reach now.
        self.lately.lock().expect("lately").clear();
        Ok(())
    }

    fn say(&self, repo: &Repo, commit: Option<String>) {
        let mut lately = self.lately.lock().expect("lately");
        let now = crate::status::now_unix();
        lately.retain(|_, (at, _)| now - *at < LATELY_SECS);
        lately.insert(repo.said(), (now, commit));
    }

    /// The commit a version is now, asked at most once an hour (1.8.0). None:
    /// GitHub did not say, and the page says nothing of it.
    async fn newest(&self, repo: &Repo) -> Option<String> {
        let now = crate::status::now_unix();
        let known = self
            .lately
            .lock()
            .expect("lately")
            .get(&repo.said())
            .cloned();
        if let Some((_, commit)) = known.filter(|(at, _)| now - at < LATELY_SECS) {
            return commit;
        }
        let github = self.github(repo, LOOK_WAIT).ok()?;
        let commit = github.commit(repo, false).await.ok();
        self.say(repo, commit.clone());
        commit
    }

    /// The commit a version is now, and its code.
    async fn fetch(&self, repo: &Repo, by_agent: bool) -> Result<(String, Vec<u8>), Refusal> {
        let github = self.github(repo, WAIT)?;
        let commit = github.commit(repo, by_agent).await?;
        let pack = github.pack(&commit).await?;
        self.say(repo, Some(commit.clone()));
        Ok((commit, pack))
    }

    fn github(&self, repo: &Repo, wait: Duration) -> Result<GitHub, Refusal> {
        let key = {
            let accounts = self.accounts.lock().expect("accounts");
            accounts.get(&repo.account.to_ascii_lowercase()).cloned()
        };
        let client = reqwest::Client::builder()
            .timeout(wait)
            .user_agent("shutup-and-run")
            // The pack is at another name. The same name again is another
            // repository: this one got another owner, or another name.
            .redirect(reqwest::redirect::Policy::custom(|to| {
                let from = to.previous().last();
                let same = from.is_some_and(|from| from.origin() == to.url().origin());
                match same || to.previous().len() > 3 {
                    true => to.stop(),
                    false => to.follow(),
                }
            }))
            .build()
            .map_err(away)?;
        let api = self.api.lock().expect("api").clone();
        Ok(GitHub {
            client,
            base: format!("{api}/repos/{}/{}", repo.account, repo.name),
            key: key.filter(|key| !key.is_empty()),
        })
    }
}

/// One repository, and the key it is read with.
struct GitHub {
    client: reqwest::Client,
    base: String,
    key: Option<String>,
}

fn away(e: reqwest::Error) -> Refusal {
    // Its address may have a pass of GitHub's to private code.
    let why = format!("GitHub was not read: {}", e.without_url());
    no(StatusCode::BAD_GATEWAY, "github", why)
}

impl GitHub {
    /// GitHub sends the pack from another name, with a pass of its own: the
    /// key does not go there (`reqwest` takes it off).
    fn get(&self, path: String, accept: &'static str) -> reqwest::RequestBuilder {
        let ask = self
            .client
            .get(format!("{}/{path}", self.base))
            .header(header::ACCEPT.as_str(), accept);
        match &self.key {
            Some(key) => ask.bearer_auth(key),
            None => ask,
        }
    }

    /// An agent's `version` is a branch or a tag: GitHub also finds, under
    /// the name of a repository, a commit of anyone's fork and what a
    /// stranger proposes to it.
    async fn commit(&self, repo: &Repo, by_agent: bool) -> Result<String, Refusal> {
        let versions = match repo.version.as_str() {
            "" => vec!["HEAD".to_string()],
            version if by_agent => vec![format!("heads/{version}"), format!("tags/{version}")],
            version => vec![version.to_string()],
        };
        let sha = "application/vnd.github.sha";
        let mut answer = None;
        for version in versions {
            let one = self.get(format!("commits/{version}"), sha).send().await;
            let one = one.map_err(away)?;
            let there = one.status().is_success();
            answer = Some(one);
            if there {
                break;
            }
        }
        let answer = refused_by(answer.expect("one version at least"), self.key.is_some())?;
        let commit = answer.text().await.map_err(away)?.trim().to_string();
        if commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
            let why = "GitHub answered something that is not a commit";
            return Err(no(StatusCode::BAD_GATEWAY, "github", why));
        }
        Ok(commit)
    }

    async fn pack(&self, commit: &str) -> Result<Vec<u8>, Refusal> {
        let answer = self.get(format!("tarball/{commit}"), "application/vnd.github+json");
        let answer = answer.send().await.map_err(away)?;
        let mut answer = refused_by(answer, self.key.is_some())?;
        let mut pack = Vec::new();
        while let Some(piece) = answer.chunk().await.map_err(away)? {
            if pack.len() + piece.len() > crate::apps::MOST_CODE {
                let most = crate::resources::human(crate::apps::MOST_CODE as u64);
                let why = format!("this repository has more than {most}, packed");
                return Err(no(StatusCode::BAD_REQUEST, "too_big", why));
            }
            pack.extend_from_slice(&piece);
        }
        Ok(pack)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Looked {
    /// As the servers keep them, one after the other with a comma.
    repos: String,
}

/// The commit each version is now, for the page to say that there is newer
/// code. It fetches none, and changes nothing.
pub(super) async fn newer(
    State(web): State<Arc<Web>>,
    axum::extract::Query(asked): axum::extract::Query<Looked>,
) -> Response {
    let mut looks = Vec::new();
    for said in asked.repos.split(',').take(MOST_LOOKED) {
        let Some(repo) = Repo::parse(said) else {
            continue;
        };
        let (web, said) = (web.clone(), said.to_string());
        looks.push(async move { (said, web.code.newest(&repo).await) });
    }
    let mut looks = futures_util::stream::iter(looks).buffer_unordered(4);
    let mut found = BTreeMap::new();
    while let Some((said, commit)) = looks.next().await {
        if let Some(commit) = commit {
            found.insert(said, commit);
        }
    }
    Json(json!({"ok": true, "commits": found})).into_response()
}

/// An account's name on GitHub, in lower case.
pub(super) fn account_ok(name: &str) -> bool {
    part_ok(name) && !name.contains('.') && name == name.to_ascii_lowercase()
}

pub(super) fn key_ok(key: &str) -> bool {
    key.len() <= 300 && key.bytes().all(|b| b.is_ascii_graphic())
}

/// What GitHub refuses, in words: it says 404 of a private repository to who
/// may not read it.
fn refused_by(answer: reqwest::Response, with_key: bool) -> Result<reqwest::Response, Refusal> {
    let status = answer.status().as_u16();
    let left = answer.headers().get("x-ratelimit-remaining");
    let out = left.is_some_and(|left| left.as_bytes() == b"0");
    match status {
        200 => Ok(answer),
        300..=399 => Err(no(
            StatusCode::BAD_REQUEST,
            "github_moved",
            "this repository has another name or another owner now: give its address of today",
        )),
        403 | 429 if out => Err(no(
            StatusCode::BAD_GATEWAY,
            "github_limit",
            "GitHub answers no more for now: an account's key raises its limit",
        )),
        401 => Err(no(
            StatusCode::BAD_REQUEST,
            "github_key",
            "GitHub does not take this account's key any more",
        )),
        403 | 404 | 409 | 422 if with_key => Err(no(
            StatusCode::BAD_REQUEST,
            "github_not_read",
            "there is no such repository or version, or the account's key does not reach it",
        )),
        403 | 404 | 409 | 422 => Err(no(
            StatusCode::BAD_REQUEST,
            "github_not_found",
            "there is no such repository or version, or it is private and its account has no key here",
        )),
        other => Err(no(
            StatusCode::BAD_GATEWAY,
            "github",
            format!("GitHub answered {other}"),
        )),
    }
}

impl Web {
    /// `repo` in what an app asks for becomes `code`, once the code is on
    /// the server. What has no `repo` stays as it is.
    pub(super) async fn with_code(
        &self,
        server: &str,
        app: &mut Value,
        by_agent: bool,
    ) -> Result<(), Refusal> {
        let Some(asked) = app.as_object_mut().and_then(|app| app.remove("repo")) else {
            return Ok(());
        };
        let repo = asked.as_str().and_then(Repo::parse).ok_or_else(|| {
            let why = "a repository is acme/pdf, acme/pdf@version, or its address on github.com";
            no(StatusCode::BAD_REQUEST, "repo", why)
        })?;
        let broke = |e: String| -> Refusal { no(StatusCode::INTERNAL_SERVER_ERROR, "broke", e) };
        let _one = self.code.one.acquire().await;
        let _one = _one.map_err(|e| broke(e.to_string()))?;
        let (commit, pack) = self.code.fetch(&repo, by_agent).await?;
        let sent = self.monitor.send_code(server, pack).await;
        let (status, answer) = sent.map_err(|e| no(StatusCode::BAD_GATEWAY, "unread", e))?;
        let Some(id) = answer["id"].as_str().filter(|_| status == 200) else {
            // One before 1.6.0 knows no such address.
            if status == 404 || status == 405 {
                let why = format!("{server} runs a version before 1.6.0: update it first");
                return Err(no(StatusCode::CONFLICT, "old_server", why));
            }
            let why = answer["error"]
                .as_str()
                .unwrap_or("the server refused the code");
            return Err(no(StatusCode::CONFLICT, "code_refused", why));
        };
        app["code"] =
            json!({"id": id, "from": repo.said(), "commit": commit, "folder": repo.folder});
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AccountForm {
    name: String,
    /// Empty: a public account's, or the key that is there.
    #[serde(default)]
    key: String,
    #[serde(default)]
    remove: bool,
}

pub(super) async fn set_account(
    State(web): State<Arc<Web>>,
    Json(form): Json<AccountForm>,
) -> Response {
    let name = form
        .name
        .trim()
        .trim_start_matches('@')
        .to_ascii_lowercase();
    let key = form.key.trim().to_string();
    let answer = |refusal: Refusal| super::apps::no(refusal);
    if !account_ok(&name) {
        let why = "an account is its name on GitHub, such as acme";
        return answer(no(StatusCode::BAD_REQUEST, "account", why));
    }
    if !key_ok(&key) {
        let why = "this is not a key of GitHub's";
        return answer(no(StatusCode::BAD_REQUEST, "account_key", why));
    }
    let mut next = web.code.all();
    if form.remove {
        next.remove(&name);
    } else {
        let kept = next.entry(name).or_default();
        if !key.is_empty() {
            *kept = key;
        }
    }
    if next.len() > MAX_ACCOUNTS {
        let why = format!("{MAX_ACCOUNTS} accounts are the most");
        return answer(no(StatusCode::BAD_REQUEST, "accounts", why));
    }
    match web.code.keep(&web.dir, next) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(e) => answer(no(StatusCode::INTERNAL_SERVER_ERROR, "broke", e)),
    }
}

#[cfg(test)]
impl Code {
    pub(super) fn ask_at(&self, api: String) {
        *self.api.lock().expect("api") = api;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_is_read_as_people_write_it() {
        let said = |text: &str| Repo::parse(text).map(|repo| (repo.said(), repo.folder));
        let plain = |text: &str| Some((text.to_string(), String::new()));
        assert_eq!(said("acme/pdf"), plain("acme/pdf"));
        assert_eq!(
            said(" https://github.com/acme/pdf.git/ "),
            plain("acme/pdf")
        );
        assert_eq!(said("acme/pdf@feature/x"), plain("acme/pdf@feature/x"));
        assert_eq!(
            said("https://github.com/acme/pdf/tree/v2"),
            plain("acme/pdf@v2")
        );
        let in_folder = "github.com/acme/tools/tree/main/apps/pdf";
        assert_eq!(
            said(&format!("https://{in_folder}?tab=readme")),
            Some((in_folder.into(), "apps/pdf".into()))
        );
        assert_eq!(said(in_folder).unwrap().0, in_folder);
        for wrong in [
            "",
            "acme",
            "acme/pdf/blob/main/x.py",
            "https://example.com/acme/pdf",
            "acme/../pdf",
            "acme/pdf@../../user",
            "acme/pdf@a..b",
            "acme/p df",
            "https://github.com/acme/pdf/tree/main/../x",
            "acme/pdf@",
        ] {
            let read = said(wrong);
            assert!(read.is_none() || wrong == "acme/pdf@", "{wrong}: {read:?}");
        }
    }
}
