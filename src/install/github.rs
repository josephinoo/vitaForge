use serde::Deserialize;
const DEFAULT_GITHUB_API_URL: &str = "https://api.github.com";
fn github_api_url() -> &'static str {
    option_env!("GITHUB_API_URL").unwrap_or(DEFAULT_GITHUB_API_URL)
}
#[derive(Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}
pub struct LatestRelease {
    pub vpk_url: String,
    pub tag: String,
}
pub fn parse_owner_repo(url: &str) -> Option<(String, String)> {
    let rest = url.split("github.com/").nth(1)?;
    let mut parts = rest.split('/').filter(|part| !part.is_empty());
    let owner = parts.next()?;
    let repo = parts.next()?.trim_end_matches(".git");
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some((owner.to_owned(), repo.to_owned()))
}

pub fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = tag.trim();
    if trimmed.contains('/') {
        return None;
    }
    // VitaDB versions often look like "v.5.0" or "V1.2"; strip leading prefix and separator.
    let s = trimmed.trim_start_matches(|c: char| matches!(c, 'v' | 'V')).trim_start_matches(['.', '-', '_']);
    let mut parts = s.split(|c: char| !c.is_ascii_digit());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

pub fn is_remote_newer(remote_tag: &str, local_version: &str) -> bool {
    let r = remote_tag.trim();
    let l = local_version.trim();
    if r.is_empty() {
        return false;
    }
    // Monorepo releases (e.g. "ports/nolf2/v0.1.0-beta.2") only match entries carrying the same prefix.
    if let Some((r_prefix, r_ver)) = r.rsplit_once('/') {
        let Some((l_prefix, l_ver)) = l.rsplit_once('/') else {
            return false;
        };
        if !r_prefix.eq_ignore_ascii_case(l_prefix) {
            return false;
        }
        return matches!((parse_semver(r_ver), parse_semver(l_ver)), (Some(rv), Some(lv)) if rv > lv);
    }
    if l.is_empty() {
        return true;
    }
    matches!((parse_semver(r), parse_semver(l)), (Some(remote), Some(local)) if remote > local)
}

pub async fn latest_release(repo_url: &str) -> Option<LatestRelease> {
    let (owner, repo) = parse_owner_repo(repo_url)?;
    let api = format!("{}/repos/{owner}/{repo}/releases/latest", github_api_url());
    let response = crate::net::client()
        .get(&api)
        .timeout(std::time::Duration::from_secs(4))
        .header("User-Agent", crate::net::USER_AGENT)
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            eprintln!(
                "github release not found (404) for {owner}/{repo}: repo has no releases yet or is private"
            );
        } else {
            eprintln!("github api returned status {} for {api}", response.status());
        }
        return None;
    }
    let release: Release = response.json().await.ok()?;
    if release.tag_name.trim().is_empty() {
        return None;
    }
    let asset = release
        .assets
        .into_iter()
        .find(|asset| asset.name.to_lowercase().ends_with(".vpk"))?;
    Some(LatestRelease {
        vpk_url: asset.browser_download_url,
        tag: release.tag_name,
    })
}

#[cfg(test)]
mod version_tests {
    use super::{is_remote_newer, parse_semver};

    #[test]
    fn parses_v_prefix() {
        assert_eq!(parse_semver("v0.1.1"), Some((0, 1, 1)));
        assert_eq!(parse_semver("0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_semver("v.5.0"), Some((5, 0, 0)));
        assert_eq!(parse_semver("V1.2"), Some((1, 2, 0)));
        assert_eq!(parse_semver("ports/nolf2/v0.1.0-beta.2"), None);
    }

    #[test]
    fn newer_than_local() {
        assert!(is_remote_newer("v0.1.1", "0.1.0"));
        assert!(!is_remote_newer("v0.1.0", "0.1.1"));
        assert!(!is_remote_newer("0.1.1", "0.1.1"));
        // VitaDB "v.5.0" must never be downgraded to "v1.1" (report #712).
        assert!(!is_remote_newer("v1.1", "v.5.0"));
        // Monorepo releases for another port must never match (reports #740, #746).
        assert!(!is_remote_newer("ports/no-one-lives-forever-2/v0.1.0-beta.2", "0.1.0"));
        assert!(!is_remote_newer("ports/no-one-lives-forever-2/v0.1.0-beta.2", "ports/crash-nitro-kart/v0.1.0"));
        assert!(is_remote_newer("ports/nolf2/v0.2.0", "ports/nolf2/v0.1.0"));
    }
}
