//! What the install downloads, each checked by its SHA-256.

use super::*;

/// The hash for `asset` in a `sha256sum` listing. The name is matched by its
/// base name, as install.sh does, because v0.1.0 recorded `dist/<asset>`.
pub(crate) fn sha256_for(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
        (base == asset && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

pub(super) fn sha256_file(path: &Path) -> WslResult<String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| err(format!("{}: {e}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| err(format!("{}: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn http_client() -> WslResult<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::limited(5))
        .user_agent(concat!("shutup-and-run/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| err(e.to_string()))
}

pub(super) async fn fetch_text(client: &reqwest::Client, url: &str) -> WslResult<String> {
    let response = client
        .get(url)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(|e| err(format!("{url}: {e}")))?;
    if !response.status().is_success() {
        return Err(err(format!("{url}: {}", response.status())));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| err(format!("{url}: {e}")))?;
    if bytes.len() > 64 * 1024 {
        return Err(err(format!("{url}: larger than expected")));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Stream `url` to `dest`, through a `.tmp` file, and check its sha256 before
/// the rename. A file already there with the right hash is kept.
pub(super) async fn download_verified(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    expected: &str,
) -> WslResult<()> {
    if dest.exists() && sha256_file(dest)? == expected {
        println!("    {} is already here and matches", dest.display());
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| err(format!("{}: {e}", parent.display())))?;
    }
    let tmp = dest.with_extension("tmp");
    let mut file =
        std::fs::File::create(&tmp).map_err(|e| err(format!("{}: {e}", tmp.display())))?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| err(format!("{url}: {e}")))?;
    if !response.status().is_success() {
        return Err(err(format!("{url}: {}", response.status())));
    }
    let total = response.content_length();
    let mut hasher = Sha256::new();
    let mut done: u64 = 0;
    let mut next_mark: u64 = 0;
    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(e) => return Err(err(format!("{url}: {e}"))),
        };
        hasher.update(&chunk);
        file.write_all(&chunk)
            .map_err(|e| err(format!("{}: {e}", tmp.display())))?;
        done += chunk.len() as u64;
        if done >= next_mark {
            match total {
                Some(total) if total > 0 => {
                    println!("    {} MiB of {} MiB", done >> 20, total >> 20)
                }
                _ => println!("    {} MiB", done >> 20),
            }
            next_mark = done + (32 << 20);
        }
    }
    drop(file);
    let actual = hex(&hasher.finalize());
    if actual != expected {
        let _ = std::fs::remove_file(&tmp);
        return Err(err(format!(
            "{url}: sha256 mismatch (expected {expected}, got {actual}). Nothing was installed."
        )));
    }
    std::fs::rename(&tmp, dest).map_err(|e| err(format!("{}: {e}", dest.display())))?;
    Ok(())
}

/// The release this .exe was built from. The Linux binary inside WSL is the
/// same version, so the two never disagree about the poll contract.
pub(super) fn release_url(asset: &str) -> String {
    format!("{RELEASE_URL}/v{}/{asset}", env!("CARGO_PKG_VERSION"))
}

pub(super) fn sums_url_for(url: &str) -> String {
    match url.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/SHA256SUMS"),
        None => "SHA256SUMS".to_string(),
    }
}

pub(super) async fn obtain_rootfs(client: &reqwest::Client, flags: &Flags) -> WslResult<PathBuf> {
    if let Some(path) = flags.get("--rootfs") {
        let path = PathBuf::from(path);
        if !path.is_file() {
            return Err(err(format!("--rootfs {}: not a file", path.display())));
        }
        return Ok(path);
    }
    let url = std::env::var("SHUTUP_AND_RUN_ROOTFS_URL").unwrap_or_else(|_| ROOTFS_URL.to_string());
    let asset = url.rsplit('/').next().unwrap_or(ROOTFS_FILE);
    let sums = fetch_text(client, &sums_url_for(&url)).await?;
    let expected = sha256_for(&sums, asset).ok_or_else(|| {
        err(format!(
            "SHA256SUMS at {} does not list {asset}",
            sums_url_for(&url)
        ))
    })?;
    let dest = data_dir().join(asset);
    println!("    {url}");
    download_verified(client, &url, &dest, &expected).await?;
    Ok(dest)
}

pub(super) async fn obtain_musl(client: &reqwest::Client, flags: &Flags) -> WslResult<PathBuf> {
    if let Some(path) = flags.get("--bin") {
        let path = PathBuf::from(path);
        if !path.is_file() {
            return Err(err(format!("--bin {}: not a file", path.display())));
        }
        return Ok(path);
    }
    let url = std::env::var("SHUTUP_AND_RUN_URL").unwrap_or_else(|_| release_url(MUSL_ASSET));
    let asset = url.rsplit('/').next().unwrap_or(MUSL_ASSET);
    let sums = fetch_text(client, &sums_url_for(&url)).await?;
    let expected = sha256_for(&sums, asset).ok_or_else(|| {
        err(format!(
            "SHA256SUMS at {} does not list {asset}",
            sums_url_for(&url)
        ))
    })?;
    let dest = data_dir().join(asset);
    println!("    {url}");
    download_verified(client, &url, &dest, &expected).await?;
    Ok(dest)
}

// ---------------------------------------------------------------------------
// doctor
