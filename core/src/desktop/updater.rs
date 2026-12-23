//! 上游源码更新、校验、备份、下载与安全解压，对应 `desktop/updater.py`。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Local;
use regex::Regex;
use serde_json::{json, Map, Value};
use sha1::{Digest, Sha1};

use super::local_source::ENGINE_DIR_NAME;
use crate::value::get_path;

pub const GITHUB_REPO: &str = "Mahiroa/fzu-auto-checkin";
pub const PROJECT_VERSION: &str = "1.6.7";
pub const PROTECTED_TOP_LEVEL: [&str; 10] = [
    "config.yaml",
    ".fzu-desktop-settings.json",
    "desktop",
    "runtime",
    "backups",
    "data",
    "logs",
    ".git",
    "local-src",
    ENGINE_DIR_NAME,
];
const API_BASE: &str = "https://api.github.com/repos/Mahiroa/fzu-auto-checkin";
const CODELOAD_BASE: &str = "https://codeload.github.com/Mahiroa/fzu-auto-checkin/zip";
const ARCHIVE_BASE: &str = "https://github.com/Mahiroa/fzu-auto-checkin/archive";
const MIRROR_PREFIX: &str = "https://gh-proxy.com/";
const USER_AGENT: &str = "fzu-auto-checkin-desktop-updater";
const PROTECTED_PATH_PREFIXES: [&str; 1] = ["server/data"];
const IGNORED_SUFFIXES: [&str; 3] = [".log", ".tmp", ".bak"];

#[derive(Debug, Clone)]
pub struct UpdateError(pub String);

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for UpdateError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub remote_sha: String,
    pub local_sha: String,
    pub has_update: bool,
    pub branch: String,
    pub checked_at: String,
    pub html_url: String,
    pub message: String,
    pub local_version: String,
    pub remote_version: String,
    pub source_match: bool,
    pub changed_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateResult {
    pub success: bool,
    pub remote_sha: String,
    pub updated_files: usize,
    pub removed_files: usize,
    pub backup_path: String,
    pub message: String,
}

fn local_iso_time() -> String {
    Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string()
}

fn url_encode_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        let c = *byte as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn mirror_prefixes() -> Vec<String> {
    // 默认优先使用镜像站加速国内/校园网访问；可用 FZU_GH_MIRROR 覆盖（逗号分隔多个）。
    if let Ok(value) = std::env::var("FZU_GH_MIRROR") {
        let custom: Vec<String> = value
            .split(',')
            .filter_map(|item| {
                let item = item.trim().trim_end_matches('/');
                (!item.is_empty()).then(|| format!("{item}/"))
            })
            .collect();
        if !custom.is_empty() {
            return custom;
        }
    }
    vec![MIRROR_PREFIX.to_string()]
}

/// 镜像站优先、GitHub 直连兜底：返回依次尝试的完整 URL 列表。
fn mirror_then_direct(url: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    for prefix in mirror_prefixes() {
        candidates.push(format!("{prefix}{url}"));
    }
    candidates.push(url.to_string());
    candidates
}

fn http_client(timeout: f64) -> Result<reqwest::blocking::Client, UpdateError> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs_f64(timeout.max(0.1)))
        .connect_timeout(Duration::from_secs_f64(timeout.clamp(3.0, 8.0)))
        .build()
        .map_err(|_| UpdateError("GitHub 请求失败，请稍后重试".into()))
}

fn http_get(url: &str, accept: &str, timeout: f64) -> Result<(u16, Vec<u8>), UpdateError> {
    let client = http_client(timeout)?;
    let response = client
        .get(url)
        .header("User-Agent", USER_AGENT)
        .header("Accept", accept)
        .send()
        .map_err(|_| UpdateError("网络请求失败".into()))?;
    let status = response.status().as_u16();
    let bytes = response
        .bytes()
        .map_err(|_| UpdateError("读取响应失败".into()))?
        .to_vec();
    Ok((status, bytes))
}

fn request_json(url: &str, timeout: f64) -> Result<Value, UpdateError> {
    let mut last_error: Option<UpdateError> = None;
    for candidate in mirror_then_direct(url) {
        match http_get(&candidate, "application/vnd.github+json", timeout) {
            Ok((status, raw)) if status < 400 => match serde_json::from_slice::<Value>(&raw) {
                Ok(data) if data.is_object() => return Ok(data),
                _ => {
                    last_error = Some(UpdateError("GitHub 返回的数据格式无效".into()));
                }
            },
            Ok(_) => {
                last_error = Some(UpdateError("GitHub 请求失败，请稍后重试".into()));
            }
            Err(_) => {
                last_error = Some(UpdateError("无法连接 GitHub，请检查网络连接".into()));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| UpdateError("无法连接 GitHub，请检查网络连接".into())))
}

fn request_text(url: &str, timeout: f64) -> Result<String, UpdateError> {
    let mut last_error: Option<UpdateError> = None;
    for candidate in mirror_then_direct(url) {
        match http_get(&candidate, "text/plain", timeout) {
            Ok((status, raw)) if status < 400 => match String::from_utf8(raw) {
                Ok(text) => return Ok(text),
                Err(_) => {
                    last_error = Some(UpdateError("上游版本文件格式无效".into()));
                }
            },
            Ok(_) => {
                last_error = Some(UpdateError("读取上游版本信息失败，请稍后重试".into()));
            }
            Err(_) => {
                last_error = Some(UpdateError("无法读取上游版本信息，请检查网络连接".into()));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| UpdateError("无法读取上游版本信息，请检查网络连接".into())))
}

fn required_string(data: &Value, key: &str, description: &str) -> Result<String, UpdateError> {
    match data.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.clone()),
        _ => Err(UpdateError(format!("GitHub 返回的数据缺少{description}"))),
    }
}

fn read_local_sha(state_path: &Path) -> Result<String, UpdateError> {
    if !state_path.exists() {
        return Ok(String::new());
    }
    let text = fs::read_to_string(state_path)
        .map_err(|_| UpdateError("读取本地更新状态失败".into()))?;
    let data: Value = serde_json::from_str(&text)
        .map_err(|_| UpdateError("读取本地更新状态失败".into()))?;
    let Some(map) = data.as_object() else {
        return Err(UpdateError("本地更新状态格式无效".into()));
    };
    match map.get("local_sha") {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(UpdateError("本地更新状态格式无效".into())),
    }
}

fn read_project_version_at(path: &Path) -> String {
    let Ok(text) = fs::read_to_string(path) else {
        return "未知".into();
    };
    let re = Regex::new(r#"\bconst\s+Version\s*=\s*"([^"\r\n]+)""#).unwrap();
    re.captures(&text)
        .map(|c| c[1].trim().to_string())
        .unwrap_or_else(|| "未知".into())
}

pub fn read_project_version(project_root: &Path) -> String {
    // 嵌套布局：上游项目位于 fzu-auto-checkin-main/，版本以其中的 server.go 为准；
    // 兼容旧的扁平布局（根目录下直接有 server/）。
    for path in [
        project_root
            .join(ENGINE_DIR_NAME)
            .join("server")
            .join("internal")
            .join("server")
            .join("server.go"),
        project_root
            .join("server")
            .join("internal")
            .join("server")
            .join("server.go"),
    ] {
        let version = read_project_version_at(&path);
        if version != "未知" {
            return version;
        }
    }
    PROJECT_VERSION.to_string()
}

fn version_newer(remote: &str, local: &str) -> bool {
    let parse = |text: &str| -> Option<Vec<u64>> {
        let parts: Vec<&str> = text.trim().split('.').collect();
        if parts.is_empty() {
            return None;
        }
        parts
            .iter()
            .map(|p| p.trim().parse::<u64>().ok())
            .collect()
    };
    match (parse(remote), parse(local)) {
        (Some(r), Some(l)) => {
            let len = r.len().max(l.len());
            for i in 0..len {
                let rv = r.get(i).copied().unwrap_or(0);
                let lv = l.get(i).copied().unwrap_or(0);
                if rv != lv {
                    return rv > lv;
                }
            }
            false
        }
        _ => remote.trim() != local.trim(),
    }
}

fn git_blob_sha(path: &Path) -> String {
    let Ok(content) = fs::read(path) else {
        return String::new();
    };
    let content = if !content.contains(&0) {
        if let Ok(text) = std::str::from_utf8(&content) {
            text.replace("\r\n", "\n").replace('\r', "\n").into_bytes()
        } else {
            content
        }
    } else {
        content
    };
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", content.len()).as_bytes());
    hasher.update(&content);
    hex::encode(hasher.finalize())
}

fn read_git_head(root: &Path) -> String {
    let mut git_dir = root.join(".git");
    if git_dir.is_file() {
        if let Ok(pointer) = fs::read_to_string(&git_dir) {
            let pointer = pointer.trim();
            if pointer.to_lowercase().starts_with("gitdir:") {
                let rel = pointer.split_once(':').map(|(_, r)| r.trim()).unwrap_or("");
                git_dir = root.join(rel);
            }
        }
    }
    let head_path = git_dir.join("HEAD");
    let Ok(head) = fs::read_to_string(&head_path) else {
        return String::new();
    };
    let head = head.trim();
    let hex_re = Regex::new(r"^[0-9a-fA-F]{40,64}$").unwrap();
    if hex_re.is_match(head) {
        return head.to_lowercase();
    }
    if !head.to_lowercase().starts_with("ref:") {
        return String::new();
    }
    let reference = head.split_once(':').map(|(_, r)| r.trim()).unwrap_or("");
    let ref_path = git_dir.join(reference);
    if ref_path.is_file() {
        if let Ok(value) = fs::read_to_string(&ref_path) {
            let value = value.trim();
            if hex_re.is_match(value) {
                return value.to_lowercase();
            }
        }
    }
    let packed = git_dir.join("packed-refs");
    if packed.is_file() {
        if let Ok(text) = fs::read_to_string(&packed) {
            for line in text.lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() == 2 && parts[1] == reference {
                    return parts[0].to_lowercase();
                }
            }
        }
    }
    String::new()
}

fn remote_tree(remote_sha: &str, timeout: f64) -> Result<BTreeMap<String, String>, UpdateError> {
    let quoted = url_encode_component(remote_sha);
    let tree_data = request_json(
        &format!("{API_BASE}/git/trees/{quoted}?recursive=1"),
        timeout,
    )?;
    if tree_data.get("truncated") == Some(&Value::Bool(true)) {
        return Err(UpdateError("上游目录过大，暂时无法可靠比较版本".into()));
    }
    let Some(entries) = tree_data.get("tree").and_then(Value::as_array) else {
        return Err(UpdateError("GitHub 返回的源码目录格式无效".into()));
    };
    let mut files = BTreeMap::new();
    for item in entries {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) != Some("blob") {
            continue;
        }
        let Some(relative) = obj.get("path").and_then(Value::as_str) else {
            return Err(UpdateError("GitHub 返回的源码目录包含无效条目".into()));
        };
        let Some(sha) = obj.get("sha").and_then(Value::as_str) else {
            return Err(UpdateError("GitHub 返回的源码目录包含无效条目".into()));
        };
        if obj.get("mode").and_then(Value::as_str) == Some("120000") {
            continue;
        }
        if is_protected_relative(relative) || is_ignored_relative(relative) {
            continue;
        }
        let parts = normalise_relative_path(relative)
            .map_err(|_| UpdateError("GitHub 返回的源码目录包含无效路径".into()))?;
        files.insert(parts.join("/"), sha.to_string());
    }
    if files.is_empty() {
        return Err(UpdateError("GitHub 返回的源码目录为空".into()));
    }
    Ok(files)
}

fn changed_managed_files(
    root: &Path,
    remote_files: &BTreeMap<String, String>,
    state_root: &Path,
) -> Vec<String> {
    let previous = load_previous_managed_files(&state_root.join("desktop").join("update-manifest.json"))
        .unwrap_or_default();
    let mut all: BTreeSet<String> = remote_files.keys().cloned().collect();
    all.extend(previous);
    let mut changed = Vec::new();
    for relative in all {
        if is_protected_relative(&relative) || is_ignored_relative(&relative) {
            continue;
        }
        let target = root.join(relative.split('/').collect::<PathBuf>());
        match remote_files.get(&relative) {
            None => {
                if target.is_file() {
                    changed.push(relative);
                }
            }
            Some(remote_sha) => {
                let local_sha = git_blob_sha(&target);
                if local_sha.is_empty() || &local_sha != remote_sha {
                    changed.push(relative);
                }
            }
        }
    }
    changed
}

fn fetch_remote_version(remote_sha: &str, timeout: f64) -> Result<String, UpdateError> {
    let re = Regex::new(r#"\bconst\s+Version\s*=\s*"([^"\r\n]+)""#).unwrap();
    let raw_url = format!(
        "https://raw.githubusercontent.com/{GITHUB_REPO}/{}/server/internal/server/server.go",
        url_encode_component(remote_sha)
    );
    // request_text 内部已按「镜像站优先、直连兜底」依次尝试。
    if let Ok(text) = request_text(&raw_url, timeout) {
        if let Some(c) = re.captures(&text) {
            return Ok(c[1].trim().to_string());
        }
    }
    // raw.githubusercontent.com 与镜像都不可用时，改走 GitHub API 的 contents 接口。
    let api_url = format!(
        "{API_BASE}/contents/server/internal/server/server.go?ref={}",
        url_encode_component(remote_sha)
    );
    if let Ok(data) = request_json(&api_url, timeout) {
        if let Some(content) = data.get("content").and_then(Value::as_str) {
            use base64::Engine as _;
            let cleaned: String = content.chars().filter(|c| !c.is_whitespace()).collect();
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(cleaned) {
                if let Ok(text) = String::from_utf8(bytes) {
                    if let Some(c) = re.captures(&text) {
                        return Ok(c[1].trim().to_string());
                    }
                }
            }
        }
    }
    Err(UpdateError("无法读取上游版本信息，请检查网络连接".into()))
}

pub fn check_for_updates(
    project_root: &Path,
    timeout: f64,
    state_root: Option<&Path>,
) -> Result<UpdateInfo, UpdateError> {
    let root = project_root;
    if !root.is_dir() {
        return Err(UpdateError("项目目录不存在".into()));
    }
    let state = state_root.unwrap_or(root);
    // 只有目录中确实存在上游项目文件夹时才做逐文件源码比较；
    // Rust 重构版不随附上游 Python 源码，此时改为比较上游版本号。
    let nested_engine = root.join(ENGINE_DIR_NAME);
    let engine_present = nested_engine.is_dir()
        || root.join("server").join("internal").join("server").join("server.go").is_file();
    // 嵌套项目存在时，受管理文件都在 fzu-auto-checkin-main/ 下；否则沿用旧的扁平根目录。
    let compare_root = if nested_engine.join("src").is_dir() || nested_engine.join("main.py").is_file() {
        nested_engine.as_path()
    } else {
        root
    };
    let local_version = read_project_version(root);
    let recorded_sha = read_local_sha(&state.join("desktop").join("update-state.json"))?;
    let api_meta = (|| -> Result<(String, String, String, String), UpdateError> {
        let repo_data = request_json(API_BASE, timeout)?;
        let branch = required_string(&repo_data, "default_branch", "默认分支")?;
        let quoted_branch = url_encode_component(&branch);
        let commit_data = request_json(&format!("{API_BASE}/commits/{quoted_branch}"), timeout)?;
        let remote_sha = required_string(&commit_data, "sha", "提交标识")?;
        let html_url = required_string(&commit_data, "html_url", "提交链接")?;
        let commit = commit_data
            .get("commit")
            .and_then(Value::as_object)
            .ok_or_else(|| UpdateError("GitHub 返回的数据缺少提交信息".into()))?;
        let committer = commit
            .get("committer")
            .and_then(Value::as_object)
            .ok_or_else(|| UpdateError("GitHub 返回的数据缺少提交时间".into()))?;
        if !committer
            .get("date")
            .and_then(Value::as_str)
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
        {
            return Err(UpdateError("GitHub 返回的数据缺少提交时间".into()));
        }
        let message = match commit.get("message") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.clone(),
            _ => return Err(UpdateError("GitHub 返回的提交说明格式无效".into())),
        };
        Ok((branch, remote_sha, html_url, message))
    })();
    // 没有上游源码目录时只比较版本号，GitHub API 限流可回退到 Git 引用接口。
    let (branch, remote_sha, html_url, message) = match api_meta {
        Ok(meta) => meta,
        Err(api_error) if !engine_present => {
            let (branch, remote_sha) =
                fetch_upstream_head_from_git(timeout).map_err(|_| api_error)?;
            let html_url = format!("https://github.com/{GITHUB_REPO}/commit/{remote_sha}");
            let message = "GitHub API 暂时不可用，已改从 Git 引用读取上游版本。".to_string();
            (branch, remote_sha, html_url, message)
        }
        Err(api_error) => return Err(api_error),
    };
    let remote_version = fetch_remote_version(&remote_sha, timeout)?;
    let (source_match, changed_files) = if engine_present {
        let remote_files = remote_tree(&remote_sha, timeout)?;
        let changed = changed_managed_files(compare_root, &remote_files, state);
        (changed.is_empty(), changed.len())
    } else {
        // 没有上游源码目录：本地版本即随程序发布的引擎版本。
        (!version_newer(&remote_version, &local_version), 0)
    };
    let git_head = read_git_head(root);
    let local_sha = if !engine_present {
        if source_match {
            remote_sha.clone()
        } else {
            String::new()
        }
    } else if source_match {
        remote_sha.clone()
    } else if !git_head.is_empty() {
        git_head.clone()
    } else if recorded_sha == remote_sha {
        recorded_sha.clone()
    } else {
        String::new()
    };
    let first_line = message
        .trim()
        .lines()
        .next()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("无提交说明");
    let summary = if !engine_present {
        if source_match {
            format!("本地未包含上游源码目录，按版本号比较：已是最新版本（v{local_version}）")
        } else {
            format!(
                "本地未包含上游源码目录，按版本号比较：上游已更新到 v{remote_version}（本地 v{local_version}）"
            )
        }
    } else if source_match {
        "本地源码与上游一致".to_string()
    } else {
        format!("本地有 {changed_files} 个受管理文件与上游不同")
    };
    Ok(UpdateInfo {
        remote_sha,
        local_sha,
        has_update: !source_match,
        branch,
        checked_at: local_iso_time(),
        html_url,
        message: format!("{first_line}\n{summary}"),
        local_version,
        remote_version,
        source_match,
        changed_files,
    })
}

fn download_failure_text(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        "连接超时".into()
    } else if let Some(status) = err.status() {
        format!("HTTP {}", status.as_u16())
    } else if err.is_connect() {
        format!("网络错误：{err}")
    } else {
        format!("网络错误：{err}")
    }
}

fn archive_download_urls(remote_sha: &str) -> Vec<String> {
    let quoted = url_encode_component(remote_sha);
    let direct = format!("{CODELOAD_BASE}/{quoted}");
    let archive = format!("{ARCHIVE_BASE}/{quoted}.zip");
    let mut urls = Vec::new();
    for prefix in mirror_prefixes() {
        urls.push(format!("{prefix}{direct}"));
        urls.push(format!("{prefix}{archive}"));
    }
    urls.push(direct);
    urls.push(archive);
    urls
}

/// 流式下载指定提交的 ZIP 压缩包，直连失败时自动改用镜像站。
pub fn download_archive(remote_sha: &str, destination: &Path, timeout: f64) -> Result<PathBuf, UpdateError> {
    if remote_sha.trim().is_empty()
        || remote_sha.contains('/')
        || remote_sha.contains('\\')
        || remote_sha == "."
        || remote_sha == ".."
    {
        return Err(UpdateError("提交标识无效".into()));
    }
    let destination = destination.to_path_buf();
    let parent = destination
        .parent()
        .ok_or_else(|| UpdateError("下载目标目录不存在".into()))?;
    if !parent.is_dir() {
        return Err(UpdateError("下载目标目录不存在".into()));
    }
    if destination.is_dir() {
        return Err(UpdateError("下载目标路径是目录".into()));
    }
    let client = http_client(timeout)?;
    let mut failed: Vec<String> = Vec::new();
    for url in archive_download_urls(remote_sha) {
        let temp_name = format!(
            ".{}.{}.part",
            destination.file_name().and_then(|n| n.to_str()).unwrap_or("download"),
            std::process::id()
        );
        let temp_path = parent.join(temp_name);
        let result = (|| -> Result<(), UpdateError> {
            let mut response = client
                .get(&url)
                .header("User-Agent", USER_AGENT)
                .header("Accept", "application/octet-stream")
                .send()
                .map_err(|e| UpdateError(download_failure_text(&e)))?;
            let status = response.status();
            if !status.is_success() {
                return Err(UpdateError(format!("HTTP {}", status.as_u16())));
            }
            let mut file = File::create(&temp_path)
                .map_err(|_| UpdateError("写入失败".into()))?;
            std::io::copy(&mut response, &mut file).map_err(|_| UpdateError("写入失败".into()))?;
            file.flush().map_err(|_| UpdateError("写入失败".into()))?;
            file.sync_all().map_err(|_| UpdateError("写入失败".into()))?;
            drop(file);
            fs::rename(&temp_path, &destination).map_err(|_| UpdateError("写入失败".into()))?;
            Ok(())
        })();
        match result {
            Ok(_) => return Ok(destination),
            Err(e) => {
                failed.push(e.0);
                let _ = fs::remove_file(&temp_path);
            }
        }
    }
    let mut seen: Vec<String> = Vec::new();
    for item in failed {
        if !seen.contains(&item) {
            seen.push(item);
        }
    }
    Err(UpdateError(format!(
        "下载更新压缩包失败（镜像站与直连均不可用）：{}，请检查网络后重试",
        seen.join("；")
    )))
}

/// GitHub REST API 未登录时每个 IP 每小时只有 60 次配额；命中限流或接口异常时，
/// 改读 Git 智能 HTTP 的引用列表（`info/refs`）解析默认分支 `main` 的最新提交。
fn fetch_upstream_head_from_git(timeout: f64) -> Result<(String, String), UpdateError> {
    let url = format!("https://github.com/{GITHUB_REPO}.git/info/refs?service=git-upload-pack");
    for candidate in mirror_then_direct(&url) {
        let Ok((status, raw)) = http_get(
            &candidate,
            "application/x-git-upload-pack-advertisement",
            timeout,
        ) else {
            continue;
        };
        if status >= 400 {
            continue;
        }
        let text = String::from_utf8_lossy(&raw);
        for line in text.split('\n') {
            let body = if line.len() >= 4
                && line.as_bytes()[..4].iter().all(|b| b.is_ascii_hexdigit())
            {
                &line[4..]
            } else {
                line
            };
            let mut parts = body.split_whitespace();
            let sha = parts.next().unwrap_or("");
            let refname = parts.next().unwrap_or("");
            if refname == "refs/heads/main"
                && sha.len() == 40
                && sha.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Ok(("main".to_string(), sha.to_string()));
            }
        }
    }
    Err(UpdateError("读取上游分支信息失败，请稍后重试".into()))
}

pub fn fetch_upstream_head(timeout: f64) -> Result<(String, String), UpdateError> {
    let api = (|| -> Result<(String, String), UpdateError> {
        let repo_data = request_json(API_BASE, timeout)?;
        let branch = required_string(&repo_data, "default_branch", "默认分支")?;
        let commit_data = request_json(
            &format!("{API_BASE}/commits/{}", url_encode_component(&branch)),
            timeout,
        )?;
        let sha = required_string(&commit_data, "sha", "提交标识")?;
        Ok((branch, sha))
    })();
    match api {
        Ok(head) => Ok(head),
        Err(api_error) => fetch_upstream_head_from_git(timeout).map_err(|_| api_error),
    }
}

fn write_json_quiet(path: &Path, data: &Value) {
    let _ = atomic_write_json(path, data);
}

/// 首次运行时把上游引擎下载到项目目录，过程失败不会留下半个目录。
pub fn bootstrap_engine(project_root: &Path, timeout: f64) -> Result<PathBuf, UpdateError> {
    let root = project_root;
    let engine = root.join(ENGINE_DIR_NAME);
    if engine.join("main.py").is_file() {
        return Ok(engine);
    }
    if engine.exists() {
        if let Ok(mut entries) = fs::read_dir(&engine) {
            if entries.next().is_some() {
                return Err(UpdateError(format!(
                    "{ENGINE_DIR_NAME} 已存在但不完整，请先备份并删除该目录后重试。"
                )));
            }
        }
    }
    let (branch, remote_sha) = fetch_upstream_head(timeout.min(20.0))?;
    let backups_dir = root.join("backups");
    fs::create_dir_all(&backups_dir).map_err(|_| UpdateError("无法创建下载目录".into()))?;
    let archive = backups_dir.join("upstream-bootstrap.zip");
    let stage = tempfile::Builder::new()
        .prefix(".engine-bootstrap-")
        .tempdir_in(root)
        .map_err(|_| UpdateError("无法创建下载目录".into()))?;
    let result = (|| -> Result<(), UpdateError> {
        download_archive(&remote_sha, &archive, timeout)?;
        let extracted = safe_extract_zip(&archive, stage.path())?;
        if !extracted.join("main.py").is_file() {
            return Err(UpdateError("上游压缩包不完整（缺少 main.py）".into()));
        }
        if engine.exists() {
            fs::remove_dir(&engine)
                .map_err(|_| UpdateError(format!("无法创建 {ENGINE_DIR_NAME}，请检查目录权限")))?;
        }
        fs::rename(&extracted, &engine)
            .map_err(|_| UpdateError("写入上游引擎失败，请检查目录权限".into()))?;
        Ok(())
    })();
    let _ = fs::remove_file(&archive);
    result?;
    write_json_quiet(
        &root.join("desktop").join("update-state.json"),
        &json!({
            "local_sha": remote_sha,
            "remote_sha": remote_sha,
            "branch": branch,
            "updated_at": local_iso_time(),
        }),
    );
    Ok(engine)
}

fn normalise_relative_path(name: &str) -> Result<Vec<String>, UpdateError> {
    if name.is_empty() || name.contains('\0') {
        return Err(UpdateError("压缩包或清单中包含无效路径".into()));
    }
    let normalised = name.replace('\\', "/");
    // PureWindowsPath 检查：绝对路径 / 盘符 / UNC
    let bytes = name.as_bytes();
    let has_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let unc = normalised.starts_with("//");
    if normalised.starts_with('/') || has_drive || unc || name.starts_with('\\') {
        return Err(UpdateError("压缩包或清单中包含绝对路径".into()));
    }
    let raw_parts: Vec<&str> = normalised.split('/').collect();
    if raw_parts.contains(&"..") {
        return Err(UpdateError("压缩包或清单中包含越界路径".into()));
    }
    let mut parts = Vec::new();
    for part in raw_parts {
        if part.is_empty() || part == "." {
            continue;
        }
        if part.contains(':') {
            return Err(UpdateError("压缩包或清单中包含无效路径".into()));
        }
        parts.push(part.to_string());
    }
    if parts.is_empty() {
        return Err(UpdateError("压缩包或清单中包含无效路径".into()));
    }
    Ok(parts)
}

fn path_is_within(path: &Path, directory: &Path) -> bool {
    let a = path.canonicalize().unwrap_or_else(|_| {
        // 目标可能尚不存在：取最近的已存在祖先做规范化拼接
        let mut existing = path.to_path_buf();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        while !existing.exists() {
            let Some(name) = existing.file_name().map(|n| n.to_os_string()) else {
                break;
            };
            tail.push(name);
            if !existing.pop() {
                break;
            }
        }
        let mut base = existing.canonicalize().unwrap_or(existing);
        for part in tail.into_iter().rev() {
            base.push(part);
        }
        base
    });
    let d = directory.canonicalize().unwrap_or_else(|_| directory.to_path_buf());
    a.starts_with(&d)
}

/// 安全解压 ZIP，并返回其中唯一的顶层目录。
pub fn safe_extract_zip(archive: &Path, destination: &Path) -> Result<PathBuf, UpdateError> {
    if !archive.is_file() {
        return Err(UpdateError("更新压缩包不存在".into()));
    }
    fs::create_dir_all(destination).map_err(|_| UpdateError("无法创建解压目录".into()))?;
    if !destination.is_dir() {
        return Err(UpdateError("解压目标不是目录".into()));
    }
    let file = File::open(archive).map_err(|_| UpdateError("解压更新压缩包失败".into()))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|_| UpdateError("解压更新压缩包失败".into()))?;
    let mut entries: Vec<(usize, Vec<String>, bool)> = Vec::new();
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|_| UpdateError("解压更新压缩包失败".into()))?;
        let parts = normalise_relative_path(entry.name())?;
        if let Some(mode) = entry.unix_mode() {
            let file_type = mode & 0o170000;
            if file_type == 0o120000 {
                return Err(UpdateError("更新压缩包中包含符号链接".into()));
            }
            if !matches!(file_type, 0 | 0o100000 | 0o040000) {
                return Err(UpdateError("更新压缩包中包含不支持的文件类型".into()));
            }
        }
        entries.push((i, parts, entry.is_dir()));
    }
    if entries.is_empty() {
        return Err(UpdateError("更新压缩包为空".into()));
    }
    let roots: BTreeSet<String> = entries.iter().map(|(_, p, _)| p[0].clone()).collect();
    if roots.len() != 1 {
        return Err(UpdateError("更新压缩包必须只包含一个顶层目录".into()));
    }
    let root_name = roots.into_iter().next().unwrap();
    for (_, parts, is_dir) in &entries {
        if !is_dir && parts.len() < 2 {
            return Err(UpdateError("更新压缩包的顶层目录格式无效".into()));
        }
    }
    let destination_resolved = destination.canonicalize().unwrap_or_else(|_| destination.to_path_buf());
    for (idx, parts, is_dir) in &entries {
        let target = destination.join(parts.iter().collect::<PathBuf>());
        if !path_is_within(&target, &destination_resolved) {
            return Err(UpdateError("更新压缩包中包含越界路径".into()));
        }
        if *is_dir {
            fs::create_dir_all(&target).map_err(|_| UpdateError("解压更新压缩包失败".into()))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|_| UpdateError("解压更新压缩包失败".into()))?;
        }
        let mut source = zip
            .by_index(*idx)
            .map_err(|_| UpdateError("解压更新压缩包失败".into()))?;
        let mut output = File::create(&target)
            .map_err(|_| UpdateError("解压更新压缩包失败".into()))?;
        std::io::copy(&mut source, &mut output)
            .map_err(|_| UpdateError("解压更新压缩包失败".into()))?;
    }
    Ok(destination.join(root_name))
}

fn is_protected_relative(relative_path: &str) -> bool {
    let normalised_slashes = relative_path.replace('\\', "/");
    let parts: Vec<&str> = normalised_slashes.split('/').collect();
    if parts.is_empty() || parts[0].is_empty() {
        return true;
    }
    let first = parts[0].to_lowercase();
    if PROTECTED_TOP_LEVEL.iter().any(|p| p.to_lowercase() == first) {
        return true;
    }
    let normalised = parts.join("/").to_lowercase();
    for prefix in PROTECTED_PATH_PREFIXES {
        if normalised == prefix || normalised.starts_with(&format!("{prefix}/")) {
            return true;
        }
    }
    false
}

fn is_ignored_relative(relative_path: &str) -> bool {
    let name = relative_path
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_lowercase();
    IGNORED_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

fn load_previous_managed_files(manifest_path: &Path) -> Result<Vec<String>, UpdateError> {
    if !manifest_path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(manifest_path)
        .map_err(|_| UpdateError("读取上次更新清单失败".into()))?;
    let data: Value = serde_json::from_str(&text)
        .map_err(|_| UpdateError("读取上次更新清单失败".into()))?;
    let Some(obj) = data.as_object() else {
        return Err(UpdateError("上次更新清单格式无效".into()));
    };
    let Some(files) = obj.get("files").and_then(Value::as_array) else {
        return Err(UpdateError("上次更新清单格式无效".into()));
    };
    let mut set: BTreeSet<String> = BTreeSet::new();
    for item in files {
        let Some(text) = item.as_str() else {
            return Err(UpdateError("上次更新清单格式无效".into()));
        };
        let parts = normalise_relative_path(text)
            .map_err(|_| UpdateError("上次更新清单格式无效".into()))?;
        set.insert(parts.join("/"));
    }
    Ok(set.into_iter().collect())
}

fn atomic_copy_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    let name = destination.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temporary = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        fs::copy(source, &temporary)?;
        fs::rename(&temporary, destination)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result
}

fn atomic_restore_file(backup: &Path, destination: &Path) -> std::io::Result<()> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    let name = destination.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temporary = parent.join(format!(".{name}.{}.restore", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        fs::copy(backup, &temporary)?;
        fs::rename(&temporary, destination)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result
}

fn atomic_write_bytes(path: &Path, content: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temporary = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut handle = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temporary)?;
        handle.write_all(content)?;
        handle.flush()?;
        handle.sync_all()?;
        drop(handle);
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    let _ = fs::remove_file(&temporary);
    result
}

fn sort_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k.clone(), sort_json(v));
            }
            let mut ordered = Map::new();
            for (k, v) in sorted {
                ordered.insert(k, v);
            }
            Value::Object(ordered)
        }
        Value::Array(items) => Value::Array(items.iter().map(sort_json).collect()),
        other => other.clone(),
    }
}

fn json_bytes(data: &Value) -> Vec<u8> {
    let sorted = sort_json(data);
    let mut text = serde_json::to_string_pretty(&sorted).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    text.into_bytes()
}

fn atomic_write_json(path: &Path, data: &Value) -> std::io::Result<()> {
    atomic_write_bytes(path, &json_bytes(data))
}

fn read_optional_bytes(path: &Path) -> Result<Option<Vec<u8>>, UpdateError> {
    if fs::symlink_metadata(path).is_err() {
        return Ok(None);
    }
    fs::read(path)
        .map(Some)
        .map_err(|_| UpdateError("读取本地更新状态失败".into()))
}

fn target_for_relative(root: &Path, relative_path: &str) -> Result<PathBuf, UpdateError> {
    let parts = normalise_relative_path(relative_path)?;
    let target = root.join(parts.iter().collect::<PathBuf>());
    if !path_is_within(&target, root) {
        return Err(UpdateError("更新清单中包含越界路径".into()));
    }
    Ok(target)
}

fn preflight_target(root: &Path, target: &Path) -> Result<(), UpdateError> {
    if !path_is_within(target, root) {
        return Err(UpdateError("更新目标路径越界".into()));
    }
    if let Ok(meta) = fs::symlink_metadata(target) {
        if meta.is_dir() && !meta.file_type().is_symlink() {
            return Err(UpdateError("更新目标路径与现有目录冲突".into()));
        }
    }
    let mut parent = target.parent();
    while let Some(cursor) = parent {
        if cursor == root || !path_is_within(cursor, root) {
            break;
        }
        if let Ok(meta) = fs::symlink_metadata(cursor) {
            if !meta.is_dir() {
                return Err(UpdateError("更新目标路径与现有文件冲突".into()));
            }
        }
        parent = cursor.parent();
    }
    Ok(())
}

fn make_parent_dirs(parent: &Path, root: &Path, created_dirs: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut missing = Vec::new();
    let mut cursor = parent.to_path_buf();
    while cursor != root && !cursor.exists() {
        missing.push(cursor.clone());
        let Some(next) = cursor.parent() else {
            break;
        };
        cursor = next.to_path_buf();
    }
    fs::create_dir_all(parent)?;
    created_dirs.extend(missing);
    Ok(())
}

fn rollback(
    created_files: &[PathBuf],
    replaced_files: &[(PathBuf, PathBuf)],
    removed_files: &[(PathBuf, PathBuf)],
    state_snapshots: &[(PathBuf, Option<Vec<u8>>)],
    created_dirs: &[PathBuf],
) -> Vec<String> {
    let mut errors = Vec::new();
    for target in created_files.iter().rev() {
        if let Ok(meta) = fs::symlink_metadata(target) {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                errors.push("新文件路径已成为目录".into());
            } else if fs::remove_file(target).is_err() {
                errors.push("无法删除本次新增文件".into());
            }
        }
    }
    for (target, backup) in removed_files.iter().rev() {
        if atomic_restore_file(backup, target).is_err() {
            errors.push("无法恢复已删除文件".into());
        }
    }
    for (target, backup) in replaced_files.iter().rev() {
        if atomic_restore_file(backup, target).is_err() {
            errors.push("无法恢复已覆盖文件".into());
        }
    }
    for (path, old_content) in state_snapshots.iter().rev() {
        let result = match old_content {
            None => match fs::remove_file(path) {
                Ok(_) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            },
            Some(content) => atomic_write_bytes(path, content),
        };
        if result.is_err() {
            errors.push("无法恢复更新状态".into());
        }
    }
    let mut dirs = created_dirs.to_vec();
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in dirs {
        let _ = fs::remove_dir(&dir);
    }
    errors
}

fn verify_applied_files(
    root: &Path,
    staged_files: &BTreeMap<String, PathBuf>,
    managed_files: &[String],
) -> Result<(), UpdateError> {
    for relative in managed_files {
        let target = target_for_relative(root, relative)?;
        let source = staged_files
            .get(relative)
            .ok_or_else(|| UpdateError("更新完整性校验失败".into()))?;
        if !target.is_file() || git_blob_sha(&target) != git_blob_sha(source) {
            return Err(UpdateError(format!("更新完整性校验失败：{relative}")));
        }
    }
    Ok(())
}

fn collect_files(dir: &Path, base: &Path, out: &mut BTreeMap<String, PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, base, out);
        } else if path.is_file() {
            if let Ok(relative) = path.strip_prefix(base) {
                let key = relative
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().to_string())
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(key, path);
            }
        }
    }
}

/// 把 ZIP 更新写入嵌套上游项目；失败时恢复本次覆盖或删除的文件。
pub fn apply_update(
    project_root: &Path,
    archive: &Path,
    remote_sha: &str,
    state_root: Option<&Path>,
) -> Result<UpdateResult, UpdateError> {
    let root = project_root;
    if !root.is_dir() {
        return Err(UpdateError("项目目录不存在".into()));
    }
    if remote_sha.trim().is_empty() {
        return Err(UpdateError("提交标识无效".into()));
    }
    let state = state_root.unwrap_or(root);
    let backups_dir = state.join("backups");
    fs::create_dir_all(&backups_dir).map_err(|_| UpdateError("无法创建备份目录".into()))?;
    if !backups_dir.is_dir() {
        return Err(UpdateError("备份路径不是目录".into()));
    }
    // 嵌套方式：上游受管理文件写入 fzu-auto-checkin-main/，不散落到程序根目录。
    let file_root = root.join(ENGINE_DIR_NAME);
    if !file_root.is_dir() {
        fs::create_dir_all(&file_root).map_err(|_| UpdateError("无法创建上游项目目录".into()))?;
    }

    let mut created_files: Vec<PathBuf> = Vec::new();
    let mut replaced_files: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut removed_files: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut state_snapshots: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    let mut created_dirs: Vec<PathBuf> = Vec::new();

    let stage_temp = tempfile::Builder::new()
        .prefix(".update-stage-")
        .tempdir_in(&backups_dir)
        .map_err(|_| UpdateError("无法创建备份目录".into()))?;

    let result: Result<UpdateResult, UpdateError> = (|| {
        let stage = safe_extract_zip(archive, stage_temp.path())?;
        let mut raw_stage_files: BTreeMap<String, PathBuf> = BTreeMap::new();
        collect_files(&stage, &stage, &mut raw_stage_files);

        let managed_files: Vec<String> = raw_stage_files
            .keys()
            .filter(|relative| !is_protected_relative(relative) && !is_ignored_relative(relative))
            .cloned()
            .collect();

        let desktop_dir = state.join("desktop");
        let state_path = desktop_dir.join("update-state.json");
        let manifest_path = desktop_dir.join("update-manifest.json");
        let previous_managed = load_previous_managed_files(&manifest_path)?;
        let files_to_remove: Vec<String> = previous_managed
            .into_iter()
            .filter(|relative| {
                !raw_stage_files.contains_key(relative)
                    && !is_protected_relative(relative)
                    && !is_ignored_relative(relative)
            })
            .collect();

        let mut changed_managed: Vec<String> = Vec::new();
        let mut unchanged_files = 0usize;
        for relative in &managed_files {
            let source = &raw_stage_files[relative];
            let target = target_for_relative(&file_root, relative)?;
            if target.is_file() && git_blob_sha(&target) == git_blob_sha(source) {
                unchanged_files += 1;
                continue;
            }
            changed_managed.push(relative.clone());
        }

        for relative in &changed_managed {
            preflight_target(&file_root, &target_for_relative(&file_root, relative)?)?;
        }
        for relative in &files_to_remove {
            let target = target_for_relative(&file_root, relative)?;
            if fs::symlink_metadata(&target).is_ok() && !target.is_dir() {
                preflight_target(&file_root, &target)?;
            }
        }

        state_snapshots = vec![
            (state_path.clone(), read_optional_bytes(&state_path)?),
            (manifest_path.clone(), read_optional_bytes(&manifest_path)?),
        ];

        let timestamp = Local::now().format("%Y%m%d%H%M%S").to_string();
        let mut random_bytes = [0u8; 5];
        for b in &mut random_bytes {
            *b = rand::random::<u8>();
        }
        let backup_dir = backups_dir.join(format!("update-{timestamp}-{}", hex::encode(random_bytes)));
        fs::create_dir(&backup_dir).map_err(|_| UpdateError("无法创建备份目录".into()))?;
        let mirror_dir = backup_dir.join("mirror");
        fs::create_dir(&mirror_dir).map_err(|_| UpdateError("无法创建备份目录".into()))?;

        for relative in &changed_managed {
            let target = target_for_relative(&file_root, relative)?;
            if fs::symlink_metadata(&target).is_ok() {
                let backup = mirror_dir.join(relative.split('/').collect::<PathBuf>());
                if let Some(parent) = backup.parent() {
                    fs::create_dir_all(parent).map_err(|_| UpdateError("无法创建备份目录".into()))?;
                }
                fs::copy(&target, &backup).map_err(|_| UpdateError("无法创建备份目录".into()))?;
                replaced_files.push((target, backup));
            }
        }
        for relative in &files_to_remove {
            let target = target_for_relative(&file_root, relative)?;
            if fs::symlink_metadata(&target).is_ok() && !target.is_dir() {
                let backup = mirror_dir.join(relative.split('/').collect::<PathBuf>());
                if let Some(parent) = backup.parent() {
                    fs::create_dir_all(parent).map_err(|_| UpdateError("无法创建备份目录".into()))?;
                }
                fs::copy(&target, &backup).map_err(|_| UpdateError("无法创建备份目录".into()))?;
                removed_files.push((target, backup));
            }
        }

        atomic_write_json(
            &backup_dir.join("manifest.json"),
            &json!({
                "remote_sha": remote_sha,
                "created_at": local_iso_time(),
                "files": managed_files,
            }),
        )
        .map_err(|_| UpdateError("无法写入更新备份".into()))?;

        let mut updated_files = 0usize;
        for relative in &changed_managed {
            let source = &raw_stage_files[relative];
            let target = target_for_relative(&file_root, relative)?;
            if let Some(parent) = target.parent() {
                make_parent_dirs(parent, &file_root, &mut created_dirs)
                    .map_err(|_| UpdateError("写入更新文件失败".into()))?;
            }
            atomic_copy_file(source, &target).map_err(|_| UpdateError("写入更新文件失败".into()))?;
            created_files.push(target);
            updated_files += 1;
        }

        let mut removed_count = 0usize;
        for (target, _backup) in &removed_files {
            match fs::remove_file(target) {
                Ok(_) => removed_count += 1,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Err(UpdateError("写入更新文件失败".into())),
            }
        }

        verify_applied_files(&file_root, &raw_stage_files, &managed_files)?;
        atomic_write_json(&manifest_path, &json!({"files": managed_files}))
            .map_err(|_| UpdateError("无法写入更新状态".into()))?;
        atomic_write_json(
            &state_path,
            &json!({
                "local_sha": remote_sha,
                "remote_sha": remote_sha,
                "updated_at": local_iso_time(),
            }),
        )
        .map_err(|_| UpdateError("无法写入更新状态".into()))?;

        if archive.file_name().and_then(|n| n.to_str()) == Some("upstream.zip")
            && archive.parent() == Some(backups_dir.as_path())
        {
            let _ = fs::remove_file(archive);
        }

        let detail = if unchanged_files > 0 {
            format!(
                "更新 {updated_files} 个文件（其余 {unchanged_files} 个与上游一致，未改动）"
            )
        } else {
            format!("更新 {updated_files} 个文件")
        };
        Ok(UpdateResult {
            success: true,
            remote_sha: remote_sha.to_string(),
            updated_files,
            removed_files: removed_count,
            backup_path: backup_dir.to_string_lossy().to_string(),
            message: format!("更新完成：{detail}，删除 {removed_count} 个文件"),
        })
    })();

    match result {
        Ok(res) => Ok(res),
        Err(exc) => {
            let reason = exc.0.clone();
            let rollback_errors = rollback(
                &created_files,
                &replaced_files,
                &removed_files,
                &state_snapshots,
                &created_dirs,
            );
            if !rollback_errors.is_empty() {
                Err(UpdateError(format!(
                    "更新失败，已尝试回滚但未能完全恢复：{reason}"
                )))
            } else {
                Err(UpdateError(format!("更新失败，已回滚：{reason}")))
            }
        }
    }
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = get_path;
    let _: Option<&dyn Read> = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_blob_sha_matches_git_hash() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "hello\n").unwrap();
        // printf 'hello\n' | git hash-object --stdin -> ce013625030ba8dba906f756967f9e9ca394464a
        assert_eq!(git_blob_sha(&file), "ce013625030ba8dba906f756967f9e9ca394464a");
    }

    #[test]
    fn relative_path_validation() {
        assert_eq!(
            normalise_relative_path("a/b.txt").unwrap(),
            vec!["a", "b.txt"]
        );
        assert!(normalise_relative_path("../evil").is_err());
        assert!(normalise_relative_path("C:\\evil").is_err());
        assert!(normalise_relative_path("/etc/passwd").is_err());
    }

    #[test]
    fn protected_paths() {
        assert!(is_protected_relative("config.yaml"));
        assert!(is_protected_relative("desktop/desktop_app.py"));
        // 本地覆盖层独立放在 local-src/，上游 main.py / src/login.py 可正常随上游更新
        assert!(!is_protected_relative("main.py"));
        assert!(!is_protected_relative("src/login.py"));
        assert!(!is_protected_relative("src/checkin.py"));
        assert!(is_ignored_relative("logs/a.log"));
    }

    #[test]
    fn safe_extract_rejects_zip_slip() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("bad.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            writer.start_file("../evil.txt", options).unwrap();
            writer.write_all(b"x").unwrap();
            writer.finish().unwrap();
        }
        let target = dir.path().join("out");
        assert!(safe_extract_zip(&zip_path, &target).is_err());
    }

    #[test]
    fn safe_extract_accepts_single_root_zip() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("good.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            writer.add_directory("repo-main/", options).unwrap();
            writer.start_file("repo-main/main.py", options).unwrap();
            writer.write_all(b"print(1)").unwrap();
            writer.finish().unwrap();
        }
        let target = dir.path().join("out");
        let extracted = safe_extract_zip(&zip_path, &target).unwrap();
        assert!(extracted.join("main.py").is_file());
        assert_eq!(extracted.file_name().unwrap(), "repo-main");
    }
    #[test]
    fn version_compare_numeric_segments() {
        assert!(version_newer("1.6.8", "1.6.7"));
        assert!(version_newer("1.7.0", "1.6.9"));
        assert!(version_newer("1.10.0", "1.9.9"));
        assert!(version_newer("2.0", "1.9.9"));
        assert!(version_newer("1.6.7.1", "1.6.7"));
        assert!(!version_newer("1.6.7", "1.6.7"));
        assert!(!version_newer("1.6.6", "1.6.7"));
        assert!(!version_newer("1.6", "1.6.0"));
    }

    #[test]
    fn mirror_candidates_prefer_mirror_then_direct() {
        let urls = mirror_then_direct("https://api.github.com/repos/x/y");
        assert!(urls.len() >= 2);
        assert!(urls[0].starts_with("https://gh-proxy.com/https://api.github.com/repos/x/y"));
        assert_eq!(urls.last().unwrap(), "https://api.github.com/repos/x/y");
        let downloads = archive_download_urls("0123456789abcdef0123456789abcdef01234567");
        assert!(downloads[0].starts_with("https://gh-proxy.com/https://codeload.github.com/"));
        assert!(downloads.last().unwrap().starts_with("https://github.com/"));
    }

    #[test]
    fn nested_project_version_reads_engine_folder() {
        let dir = tempfile::tempdir().unwrap();
        let go = dir
            .path()
            .join(ENGINE_DIR_NAME)
            .join("server/internal/server");
        std::fs::create_dir_all(&go).unwrap();
        std::fs::write(go.join("server.go"), "package server\nconst Version = \"1.6.7\"\n").unwrap();
        assert_eq!(read_project_version(dir.path()), "1.6.7");
    }

    #[test]
    fn apply_update_writes_into_nested_engine_dir() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("upstream.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            writer.add_directory("repo-main/", options).unwrap();
            for (name, body) in [
                ("repo-main/README.md", "readme"),
                ("repo-main/src/checkin.py", "print(1)"),
                ("repo-main/main.py", "upstream main"),
                ("repo-main/src/login.py", "upstream login"),
                ("repo-main/config.yaml", "secret: true"),
                ("repo-main/desktop/foo.py", "print(2)"),
            ] {
                writer.start_file(name, options).unwrap();
                writer.write_all(body.as_bytes()).unwrap();
            }
            writer.finish().unwrap();
        }
        let sha = "0123456789abcdef0123456789abcdef01234567";
        let result = apply_update(dir.path(), &zip_path, sha, None).unwrap();
        assert!(result.success);
        let engine = dir.path().join(ENGINE_DIR_NAME);
        assert!(engine.join("README.md").is_file());
        assert!(engine.join("src/checkin.py").is_file());
        // 上游项目文件随上游更新写入嵌套目录；用户配置与桌面端文件仍受保护
        assert_eq!(
            fs::read_to_string(engine.join("main.py")).unwrap(),
            "upstream main"
        );
        assert_eq!(
            fs::read_to_string(engine.join("src/login.py")).unwrap(),
            "upstream login"
        );
        assert!(!engine.join("config.yaml").exists());
        assert!(!engine.join("desktop/foo.py").exists());
        // 不再散落到程序根目录
        assert!(!dir.path().join("README.md").exists());
        assert!(!dir.path().join("src/checkin.py").exists());
    }

    #[test]
    fn project_version_without_source_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_project_version(dir.path()), PROJECT_VERSION);
        let go = dir.path().join("server/internal/server");
        std::fs::create_dir_all(&go).unwrap();
        std::fs::write(go.join("server.go"), "package server\nconst Version = \"9.9.9\"\n").unwrap();
        assert_eq!(read_project_version(dir.path()), "9.9.9");
    }

}
