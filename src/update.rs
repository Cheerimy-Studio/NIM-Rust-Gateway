//! 按当前发行版检查更新，备份后替换二进制，支持回滚。
//! 自建源与 GitHub 更新包都要核对平台和内置版本标识。

use serde_json::Value;
use std::path::{Path, PathBuf};

const SKIP_DIRS: &[&str] = &["data", "tests", "backup", "_update_tmp", ".git", "target"];

// 更新源被篡改/异常时的资源上限：下载 256MB、解压总量 512MB、单文件 256MB。
const MAX_UPDATE_BYTES: usize = 256 * 1024 * 1024;
const MAX_UNPACK_BYTES: u64 = 512 * 1024 * 1024;
const MAX_UNPACK_FILE: u64 = 256 * 1024 * 1024;

const DEFAULT_REPO: &str = "Cheerimy-Studio/NIM-Rust-Gateway";

// 更新/回滚互斥：两个安装流程并发共用 _update_tmp 会互相拆台（解包报路径不存在）。
// 触发源有手动端点与定时自动检查两条，必须串行。
static UPDATE_IN_PROGRESS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 进程启动时捕获的可执行文件路径。
///
/// 运行中二进制被替换/删除后（面板覆盖部署、上一次更新换过文件），
/// Linux 的 /proc/self/exe 会变成 "... (deleted)" 且原路径可能已不存在 ——
/// 更新/重启若在那一刻重新解析路径，就会「备份当前二进制」失败把更新卡死。
/// 启动时路径一定存在，以它为准。
static EXE_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn set_exe_path(p: PathBuf) {
    let _ = EXE_PATH.set(p);
}

pub fn exe_path() -> Option<PathBuf> {
    if let Some(p) = EXE_PATH.get() {
        return Some(p.clone());
    }
    let raw = std::env::current_exe().ok()?;
    let s = raw.to_string_lossy().to_string();
    if let Some(stripped) = s.strip_suffix(" (deleted)") {
        return Some(PathBuf::from(stripped));
    }
    Some(raw)
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .user_agent("nim-gateway")
        .build()
        .unwrap_or_default()
}

async fn http_get_bytes(url: &str) -> Result<Vec<u8>, String> {
    // 到 GitHub 的链路常见瞬断（连接重置 / 响应体截断），自动重试一次
    let mut last = String::new();
    for attempt in 0..2 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        let client = http_client();
        match client.get(url).send().await {
            Ok(mut r) if r.status().is_success() => {
                if r.content_length()
                    .is_some_and(|n| n as usize > MAX_UPDATE_BYTES)
                {
                    return Err(format!(
                        "更新包超过 {}MB 上限",
                        MAX_UPDATE_BYTES / 1024 / 1024
                    ));
                }
                let mut out = Vec::new();
                loop {
                    match r.chunk().await {
                        Ok(Some(chunk)) => {
                            if out.len() + chunk.len() > MAX_UPDATE_BYTES {
                                return Err(format!(
                                    "更新包超过 {}MB 上限",
                                    MAX_UPDATE_BYTES / 1024 / 1024
                                ));
                            }
                            out.extend_from_slice(&chunk);
                        }
                        Ok(None) => return Ok(out),
                        Err(e) => {
                            last = format!("下载失败: {}", e);
                            break;
                        }
                    }
                }
            }
            Ok(r)
                if r.status() == reqwest::StatusCode::FORBIDDEN
                    || r.status() == reqwest::StatusCode::TOO_MANY_REQUESTS =>
            {
                return Err("更新源限流（HTTP 403/429），请稍后重试或改用自建更新源".into());
            }
            Ok(r) => return Err(format!("更新源返回 HTTP {}", r.status())),
            Err(e) => last = format!("下载失败: {}", e),
        }
    }
    Err(last)
}

/// 显式配置 NGW_UPDATE_SHA256 时校验下载内容；不配置则保持旧行为。
fn verify_update_sha256(data: &[u8]) -> Result<(), String> {
    let expected = std::env::var("NGW_UPDATE_SHA256")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if expected.is_empty() {
        return Ok(());
    }
    use sha2::{Digest, Sha256};
    let got = format!("{:x}", Sha256::digest(data));
    if got == expected {
        Ok(())
    } else {
        Err(format!(
            "更新包 SHA-256 校验失败（期望 {}，实际 {}）",
            expected, got
        ))
    }
}

/// 更新地址只允许 https；本机回环保留 http（测试/内网自建源）。
fn update_url_ok(raw: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(raw) else {
        return false;
    };
    if u.scheme() == "https" {
        return true;
    }
    if u.scheme() != "http" {
        return false;
    }
    let host = u.host_str().unwrap_or("");
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
}

pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-Opensource");
const EDITION: &str = "Opensource";
const BINARY_MARKER: &[u8] = b"NIM-Rust-Gateway:edition=Opensource:";
/// 只接受精确的三段式稳定版本。按数字比较，不能依赖发布时间或列表顺序。
fn release_number(tag: &str) -> Option<[u64; 3]> {
    let tag = tag.strip_prefix(['v', 'V'])?;
    let version = tag.strip_suffix(EDITION)?.strip_suffix('-')?;
    let mut parts = version.split('.');
    let mut result = [0; 3];
    for part in &mut result {
        let s = parts.next()?;
        if !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0')) {
            return None;
        }
        *part = s.parse().ok()?;
    }
    parts.next().is_none().then_some(result)
}

fn latest_in_page(page: &[Value]) -> Option<([u64; 3], &Value)> {
    page.iter()
        .filter_map(|item| {
            if item
                .get("draft")
                .is_some_and(|v| v.as_bool() != Some(false))
                || item
                    .get("prerelease")
                    .is_some_and(|v| v.as_bool() != Some(false))
            {
                return None;
            }
            Some((release_number(item["tag_name"].as_str()?)?, item))
        })
        .max_by_key(|(number, _)| *number)
}

#[cfg(test)]
mod channel_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn filters_editions_and_sorts_numerically() {
        let other = if EDITION == "Official" {
            "Opensource"
        } else {
            "Official"
        };
        let items = json!([
          {"tag_name":format!("v99.0.0-{other}")},
          {"tag_name":format!("v2.10.2-{EDITION}")},
          {"tag_name":format!("v3.0.0-{EDITION}"),"prerelease":true},
          {"tag_name":format!("v3.0.0-{EDITION}"),"draft":true},
          {"tag_name":format!("V2.9.9-{EDITION}")},
          {"tag_name":"v9.0.0"}
        ]);
        assert_eq!(
            latest_in_page(items.as_array().unwrap()).unwrap().0,
            [2, 10, 2]
        );
        assert!(latest_in_page(&[json!({"tag_name":format!("v3.0.0-{other}")})]).is_none());
        for bad in [
            "v1..3",
            "1.2.3",
            "vv1.2.3",
            "v1.2.3-rc",
            "v1.2",
            "v1.2.3.4",
            "v1.2.03",
            "v+1.2.3",
        ] {
            assert_eq!(release_number(&format!("{bad}-{EDITION}")), None);
        }
    }
}

/// 检查和安装共用同一个选择逻辑。旧版的 latest 可独立保留给过渡版。
async fn newer_release() -> Result<Option<Value>, String> {
    let api_base =
        std::env::var("NGW_UPDATE_API_BASE").unwrap_or_else(|_| "https://api.github.com".into());
    let repo = std::env::var("NGW_UPDATE_REPO").unwrap_or_else(|_| DEFAULT_REPO.into());
    let api = format!("{}/repos/{}/releases", api_base.trim_end_matches('/'), repo);
    if !update_url_ok(&api) {
        return Err("更新接口必须使用 HTTPS（本机回环除外）".into());
    }
    let current = release_number(&format!("v{VERSION}")).ok_or("当前版本号格式错误")?;
    let mut best = None;
    let mut number = current;
    for page in 1..=10 {
        let url = format!("{api}?per_page=100&page={page}");
        let bytes = http_get_bytes(&url).await?;
        let items: Vec<Value> =
            serde_json::from_slice(&bytes).map_err(|_| "更新源未返回有效的发行列表")?;
        if let Some((candidate, item)) = latest_in_page(&items) {
            if candidate > number {
                number = candidate;
                best = Some(item.clone());
            }
        }
        if items.len() < 100 {
            break;
        }
    }
    Ok(best)
}

pub async fn check_newer_tag() -> Result<Option<String>, String> {
    Ok(newer_release()
        .await?
        .and_then(|v| v["tag_name"].as_str().map(str::to_owned)))
}

fn platform_asset(rel: &Value) -> Result<&Value, String> {
    let want = format!(
        "nim-gateway-{}-{}.tar.gz",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    rel["assets"]
        .as_array()
        .and_then(|all| all.iter().find(|a| a["name"].as_str() == Some(&want)))
        .ok_or_else(|| format!("当前发行版缺少 {want}"))
}

/// 获取更新内容。Ok(None) = 已是最新版本。第三项是来源 tag（显式更新源没有 tag，给空串）。
async fn fetch_payload() -> Result<Option<(Vec<u8>, String, String)>, String> {
    // 1. 显式更新源：始终安装指向的内容
    if let Ok(u) = std::env::var("NGW_UPDATE_URL") {
        let u = u.trim();
        if !u.is_empty() {
            if !update_url_ok(u) {
                return Err("更新地址必须使用 https（本机回环地址可用 http）".into());
            }
            let data = http_get_bytes(u).await?;
            verify_update_sha256(&data)?;
            return Ok(Some((data, "更新完成".into(), String::new())));
        }
    }
    let Some(rel) = newer_release().await? else {
        return Ok(None);
    };
    let tag = rel["tag_name"].as_str().ok_or("缺少版本标签")?.to_owned();
    let asset = platform_asset(&rel)?;
    let asset_url = asset["browser_download_url"]
        .as_str()
        .ok_or("缺少更新包地址")?;
    if !update_url_ok(asset_url) {
        return Err("更新资产地址必须使用 HTTPS（本机回环除外）".into());
    }
    let data = http_get_bytes(asset_url).await?;
    if let Some(digest) = asset["digest"].as_str() {
        use sha2::{Digest, Sha256};
        if format!("sha256:{:x}", Sha256::digest(&data)) != digest {
            return Err("更新包与发行页 SHA-256 不一致".into());
        }
    }
    verify_update_sha256(&data)?;
    Ok(Some((data, format!("已更新到 {tag}"), tag)))
}

/// 识别被误传到同一标签的其他发行版。摘要校验独立完成。
fn matches_edition(path: &Path) -> bool {
    is_exec_image(path)
        && std::fs::read(path).is_ok_and(|data| {
            data.windows(BINARY_MARKER.len())
                .any(|chunk| chunk == BINARY_MARKER)
        })
}

/// 在解包目录里找当前平台的二进制候选。
fn find_platform_binary(src: &Path) -> Option<PathBuf> {
    let exe_ext = if cfg!(windows) { ".exe" } else { "" };
    let mut candidates: Vec<PathBuf> = Vec::new();
    fn walk(dir: &Path, skip: &[&str], out: &mut Vec<PathBuf>, depth: usize) {
        if depth > 4 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = p
                .file_name()
                .map(|x| x.to_string_lossy().to_string())
                .unwrap_or_default();
            if p.is_dir() {
                if skip.contains(&name.as_str()) {
                    continue;
                }
                walk(&p, skip, out, depth + 1);
            } else if name.starts_with("nim-gateway") {
                out.push(p);
            }
        }
    }
    walk(src, SKIP_DIRS, &mut candidates, 0);
    candidates.into_iter().find(|p| {
        if cfg!(windows) {
            p.to_string_lossy().ends_with(exe_ext)
        } else {
            // 无扩展名平台上 nim-gateway.service / nim-gateway-notes.txt 同样命中前缀：
            // 校验 ELF magic，避免把附件装成主程序后 exec 失败、网关直接下线
            is_exec_image(p)
        }
    })
}

/// 平台可执行文件魔数：Unix=ELF，Windows=MZ。
fn is_exec_image(p: &Path) -> bool {
    use std::io::Read;
    let mut buf = [0u8; 4];
    let Ok(mut f) = std::fs::File::open(p) else {
        return false;
    };
    if f.read_exact(&mut buf).is_err() {
        return false;
    }
    if cfg!(windows) {
        &buf[..2] == b"MZ"
    } else {
        buf == *b"\x7fELF"
    }
}

/// 备份当前代码与数据到 backup/（与 Python 版语义一致：回滚只能一次，用完即删）。
fn backup_current() -> Result<(), String> {
    // 先把内存里未落盘的变更刷下去：备份缺了最近 2 秒写入的话，
    // 回滚后就是真实丢数据（余额/日志都可能在窗口内）
    crate::store::store().flush();
    let base = base_dir();
    let backup = base.join("backup");
    std::fs::create_dir_all(&backup).map_err(|e| format!("创建备份目录失败: {}", e))?;
    if let Some(exe) = exe_path() {
        let dst = backup.join(if cfg!(windows) {
            "nim-gateway.exe.bak"
        } else {
            "nim-gateway.bak"
        });
        match std::fs::copy(&exe, &dst) {
            Ok(_) => {}
            // 启动后文件被替换/删除（面板重新部署过）时源文件可能已不存在：
            // 不能因此把整个更新卡死——数据备份照做，只是本次没有二进制可回滚
            Err(e) => eprintln!(
                "[update] 备份二进制失败({}: {})，本次无二进制回滚",
                exe.display(),
                e
            ),
        }
    }
    // 数据备份：分表目录整目录拷贝（保留旧版单文件兼容）
    let db_dir = crate::store::db_dir();
    if db_dir.is_dir() {
        let dst = backup.join("data").join("db");
        copy_dir(&db_dir, &dst)?;
    }
    let legacy = crate::store::data_dir().join("db.json");
    if legacy.exists() {
        let data_dir = backup.join("data");
        std::fs::create_dir_all(&data_dir).ok();
        std::fs::copy(&legacy, data_dir.join("db.json"))
            .map_err(|e| format!("备份数据失败: {}", e))?;
    }
    Ok(())
}

fn base_dir() -> PathBuf {
    std::env::var("NGW_BASE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            exe_path()
                .and_then(|p| p.parent().map(|x| x.to_path_buf()))
                .unwrap_or_else(|| PathBuf::from("."))
        })
}

/// 自动更新「已经装过的 tag」标记。
///
/// 版本比较拿的是 tag（如 v1.7.25）和 Cargo.toml 的 version：发版时忘了同步
/// version，装完的二进制报告的仍是旧号，下一轮检查又判定「有新版本」→ 再下载、
/// 再覆盖、再重启，无限循环。装成功就把 tag 记在盘上，下轮见到同一个 tag 就停手。
fn applied_marker() -> PathBuf {
    crate::store::data_dir().join("update_applied_tag")
}

/// 上一次成功安装的 tag；从未装过返回空串。
pub fn applied_tag() -> String {
    std::fs::read_to_string(applied_marker())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn mark_applied(tag: &str) {
    let p = applied_marker();
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Err(e) = std::fs::write(&p, tag) {
        eprintln!(
            "[update] 写入更新标记失败({}: {})，下轮可能重复检查同一版本",
            p.display(),
            e
        );
    }
}

/// 拉取更新源 → 解包 → 校验平台二进制 → 备份 → 覆盖。任何一步失败都不动现有文件。
pub async fn remote_update() -> (bool, String) {
    if UPDATE_IN_PROGRESS.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return (false, "已有一次更新正在进行中，请稍后再试".into());
    }
    let r = remote_update_inner().await;
    UPDATE_IN_PROGRESS.store(false, std::sync::atomic::Ordering::SeqCst);
    r
}

async fn remote_update_inner() -> (bool, String) {
    let (data, label, tag) = match fetch_payload().await {
        Err(msg) => return (false, msg),
        Ok(None) => {
            return (true, format!("已是最新版本 v{VERSION}"));
        }
        Ok(Some(x)) => x,
    };
    // 下载内容直接是二进制（ELF/PE 魔数）时跳过解包：自建更新源放一个裸二进制即可
    let direct_binary = data.starts_with(b"\x7fELF") || data.starts_with(b"MZ");
    let new_bin;
    let tmp = base_dir().join("_update_tmp");
    if direct_binary {
        let stage = tmp.join(if cfg!(windows) {
            "nim-gateway-update.exe"
        } else {
            "nim-gateway-update"
        });
        let _ = std::fs::remove_dir_all(&tmp);
        if std::fs::create_dir_all(&tmp).is_err() {
            return (false, "创建临时目录失败".into());
        }
        if std::fs::write(&stage, &data).is_err() {
            let _ = std::fs::remove_dir_all(&tmp);
            return (false, "暂存更新二进制失败".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&stage, std::fs::Permissions::from_mode(0o755));
        }
        new_bin = stage;
    } else {
        let _ = std::fs::remove_dir_all(&tmp);
        if std::fs::create_dir_all(&tmp).is_err() {
            return (false, "创建临时目录失败".into());
        }
        // tar.gz 解包（挡绝对路径与 ..）
        if let Err(e) = unpack_tar_gz(&data, &tmp) {
            let _ = std::fs::remove_dir_all(&tmp);
            return (false, format!("解包失败: {}", e));
        }
        match find_platform_binary(&tmp) {
            Some(b) => new_bin = b,
            None => {
                let _ = std::fs::remove_dir_all(&tmp);
                return (
                    false,
                    "更新包缺少当前平台的二进制，更新源需提供 Rust 版二进制".into(),
                );
            }
        }
    }
    if !matches_edition(&new_bin) {
        let _ = std::fs::remove_dir_all(&tmp);
        return (false, format!("更新包平台或发行版不匹配，当前为 {EDITION}"));
    }
    // 演练模式（NGW_UPDATE_DRYRUN=1）：下载→解包→自检，不覆盖、不重启
    if std::env::var("NGW_UPDATE_DRYRUN").as_deref() == Ok("1") {
        let _ = std::fs::remove_dir_all(&tmp);
        return (true, "演练通过，更新包完整，未覆盖文件".into());
    }
    let Some(exe) = exe_path() else {
        let _ = std::fs::remove_dir_all(&tmp);
        return (false, "无法定位当前可执行文件".into());
    };
    if let Err(e) = backup_current() {
        let _ = std::fs::remove_dir_all(&tmp);
        return (false, e);
    }
    // 替换：Windows 上运行中的 exe 不能直接覆盖，先改名再写入
    let old = exe.with_extension("old");
    let _ = std::fs::remove_file(&old);
    if std::fs::rename(&exe, &old).is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
        return (false, "无法重命名当前可执行文件（可能被占用）".into());
    }
    if let Err(e) = std::fs::copy(&new_bin, &exe) {
        // 回滚改名，保证当前进程映像路径仍然有效
        let _ = std::fs::rename(&old, &exe);
        let _ = std::fs::remove_dir_all(&tmp);
        return (false, format!("覆盖失败: {}", e));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755));
    }
    let _ = std::fs::remove_dir_all(&tmp);
    // 装成功先落标记（重启有 2 秒延迟，这里同步写，赶在重启前）
    if !tag.is_empty() {
        mark_applied(&tag);
    }
    // 先返回结果、随后自重启（与 Python 版的 2 秒延迟语义一致：由调用方先回响应）
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        crate::self_restart("远程更新完成");
    });
    (true, format!("{},网关正在自动重启", label))
}

/// 回滚到上次更新前（可执行文件 + 数据）。只能回滚一次，备份用完即删。
pub async fn remote_rollback() -> (bool, String) {
    if UPDATE_IN_PROGRESS.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return (false, "已有一次更新/回滚正在进行中，请稍后再试".into());
    }
    let r = remote_rollback_inner().await;
    UPDATE_IN_PROGRESS.store(false, std::sync::atomic::Ordering::SeqCst);
    r
}

async fn remote_rollback_inner() -> (bool, String) {
    let backup = base_dir().join("backup");
    let bak_exe = backup.join(if cfg!(windows) {
        "nim-gateway.exe.bak"
    } else {
        "nim-gateway.bak"
    });
    if !bak_exe.exists() {
        return (false, "没有可用备份".into());
    }
    let Some(exe) = exe_path() else {
        return (false, "无法定位当前可执行文件".into());
    };
    let old = exe.with_extension("old");
    let _ = std::fs::remove_file(&old);
    if std::fs::rename(&exe, &old).is_err() {
        return (false, "无法重命名当前可执行文件（可能被占用）".into());
    }
    if let Err(e) = std::fs::copy(&bak_exe, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return (false, format!("回滚失败: {}", e));
    }
    let _ = std::fs::remove_file(&bak_exe);
    // 数据回滚：分表目录整目录替换。回滚前的现势数据改名为 db.pre-rollback 留底，
    // 万一管理员后悔还能手工找回（下次回滚时覆盖）
    let bak_dir = backup.join("data").join("db");
    if bak_dir.is_dir() {
        let cur = crate::store::db_dir();
        let rollback_copy = crate::store::data_dir().join("db.rollback");
        let _ = std::fs::remove_dir_all(&rollback_copy);
        if cur.is_dir() {
            let _ = std::fs::rename(&cur, &rollback_copy);
        }
        if copy_dir(&bak_dir, &cur).is_err() && rollback_copy.is_dir() {
            let _ = std::fs::remove_dir_all(&cur);
            let _ = std::fs::rename(&rollback_copy, &cur);
        }
        if rollback_copy.is_dir() {
            let keep = crate::store::data_dir().join("db.pre-rollback");
            let _ = std::fs::remove_dir_all(&keep);
            let _ = std::fs::rename(&rollback_copy, &keep);
        }
    }
    let bak_legacy = backup.join("data").join("db.json");
    if bak_legacy.exists() {
        let legacy = crate::store::data_dir().join("db.json");
        let _ = std::fs::copy(&bak_legacy, &legacy);
        let _ = std::fs::remove_file(&bak_legacy);
    }
    // 磁盘数据已被换掉，内存 memo 还是回滚前的旧账：不立刻作废的话，
    // 重启前这几秒里任何一次计费/写日志都会经 flush 把旧数据写回磁盘，
    // 把刚恢复的数据再次覆盖（等于回滚白做）
    crate::store::store().discard_memory();
    let _ = std::fs::remove_dir_all(&backup);
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        crate::self_restart("回滚完成");
    });
    (true, "已回滚,网关正在自动重启(数秒)".into())
}

fn unpack_tar_gz(data: &[u8], dest: &Path) -> Result<(), String> {
    use std::io::Read;
    let gz = flate2::read::GzDecoder::new(data);
    let mut tar = tar::Archive::new(gz);
    let entries = tar.entries().map_err(|e| e.to_string())?;
    let mut total: u64 = 0;
    for e in entries {
        let mut e = e.map_err(|e| e.to_string())?;
        let path = e.path().map_err(|e| e.to_string())?.to_path_buf();
        let name = path.to_string_lossy().replace('\\', "/");
        if name.starts_with('/') || name.contains("../") {
            continue;
        }
        let t = e.header().entry_type();
        if t.is_dir() {
            let _ = std::fs::create_dir_all(dest.join(&path));
            continue;
        }
        if !t.is_file() {
            continue;
        }
        let out_path = dest.join(&path);
        // 最终防线：join 之后必须仍在解包目录内（Windows 盘符类绝对路径
        // 如 "C:/evil" 不以 / 开头，前面的字符串检查拦不住）
        if !out_path.starts_with(dest) {
            continue;
        }
        if let Some(parent) = out_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let size = e.size();
        if size > MAX_UNPACK_FILE {
            return Err("更新包内单个文件超过大小上限".into());
        }
        total = total.saturating_add(size);
        if total > MAX_UNPACK_BYTES {
            return Err("更新包解压后超过大小上限".into());
        }
        let mut buf = Vec::new();
        e.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        if buf.len() as u64 > MAX_UNPACK_FILE {
            return Err("更新包内单个文件超过大小上限".into());
        }
        std::fs::write(&out_path, buf).map_err(|e| e.to_string())?;
        // tarball 里的执行位必须保留（Linux 上 fs::write 默认 0644，新二进制会起不来）
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = e.header().mode().map(|m| m & 0o777).unwrap_or(0o644);
            let _ = std::fs::set_permissions(&out_path, std::fs::Permissions::from_mode(mode));
        }
    }
    Ok(())
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("创建目录失败: {}", e))?;
    let rd = std::fs::read_dir(src).map_err(|e| format!("读取目录失败: {}", e))?;
    for e in rd {
        let e = e.map_err(|err| format!("读取备份条目失败: {}", err))?;
        let p = e.path();
        let name = e.file_name();
        let label = name.to_string_lossy();
        if label.ends_with(".tmp") || label.contains(".corrupt-") || label.contains(".rollback") {
            continue;
        }
        let kind = e
            .file_type()
            .map_err(|err| format!("读取文件类型失败: {}", err))?;
        // Do not follow symlinks outside the data directory.
        if kind.is_dir() {
            copy_dir(&p, &dst.join(&name))?;
        } else if kind.is_file() {
            std::fs::copy(&p, dst.join(&name))
                .map_err(|err| format!("拷贝 {} 失败: {}", label, err))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_platform_and_edition() {
        let name = format!(
            "nim-gateway-{}-{}.tar.gz",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        let wrong = serde_json::json!({"assets":[{"name":format!("other-{name}")}]});
        assert!(platform_asset(&wrong).is_err());
        assert!(matches_edition(&std::env::current_exe().unwrap()));
    }

    #[test]
    fn backup_preserves_nested_sign_records() {
        let root = std::env::temp_dir().join(format!("ngw-backup-{}", crate::util::rand_hex(8)));
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(src.join("signs")).unwrap();
        std::fs::write(src.join("users.json"), b"users").unwrap();
        std::fs::write(src.join("signs/sign_2026-10-11.json"), b"signs").unwrap();
        std::fs::write(src.join("partial.tmp"), b"partial").unwrap();
        copy_dir(&src, &dst).unwrap();
        assert_eq!(std::fs::read(dst.join("users.json")).unwrap(), b"users");
        assert_eq!(
            std::fs::read(dst.join("signs/sign_2026-10-11.json")).unwrap(),
            b"signs"
        );
        assert!(!dst.join("partial.tmp").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
