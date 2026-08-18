//! `quantbrew notify`（SPEC-M13-增量.md §2）：webhook 通知配置管理，替代"手改
//! `scripts/notify_config.json`"。字段形状（`type`/`url`/`secret`）逐字段对照
//! `scripts/paper_notify.py` 的 `load_channels()`/`SENDERS` 核对过（见该文件），
//! 不是凭记忆写的——四个渠道类型 `feishu`/`dingtalk`/`bark`/`generic` 取自
//! `paper_notify.py` 的 `SENDERS` 字典键，配置文件可以是单个 JSON 对象或对象数组
//! （`load_channels` 两种形状都接受），本命令只管理"单一渠道"这个最常见场景
//! （数组形态仍然可以像以前一样手工维护，`show`/`test`/`off` 对数组一样能读）。
//!
//! 打码纪律（SPEC 原文："secret/url 永不完整出现在 stdout/日志"）：
//! - `show`：url 只显示后 8 位，secret 全打码（只显示"已设置"/"未设置"，不显示
//!   长度、不显示任何字符）。
//! - `test`：子进程 `paper_notify.py` 自己的输出里可能包含完整 url（比如
//!   `_post_json` 的 `--dry-run` 分支会打印完整 url；`quantbrew notify test`
//!   不使用 `--dry-run`，用真实发送，但即使如此也不能假设子进程输出永远不会
//!   泄露——统一做法是：拿到子进程的完整 stdout/stderr 后，把已知的真实
//!   url/secret 字符串**原样替换**成打码形式，再打印给用户，不管子进程原本
//!   打印了多完整。

use std::io::Write as _;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

const NOTIFY_CONFIG_PATH: &str = "scripts/notify_config.json";
const VALID_TYPES: [&str; 4] = ["feishu", "dingtalk", "bark", "generic"];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct NotifyChannel {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    secret: Option<String>,
}

/// `scripts/notify_config.json` 既可以是单个对象也可以是数组（`paper_notify.py`
/// 的 `load_channels()` 两种都接受）；用 `untagged` 在反序列化时自动判别，不需要
/// 额外的形状字段。
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum NotifyConfigFile {
    Single(NotifyChannel),
    Multiple(Vec<NotifyChannel>),
}

fn config_path() -> &'static Path {
    Path::new(NOTIFY_CONFIG_PATH)
}

/// 读取现有配置，规范化成 `Vec<NotifyChannel>`；文件不存在 = 未配置，返回空
/// `Vec`（不是错误——同 `paper_notify.py` 的"未配置就静默跳过"惯例，只是这里
/// 由调用方决定要不要把"空"当成一种需要报错的状态）。
fn read_channels() -> anyhow::Result<Vec<NotifyChannel>> {
    let path = config_path();
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("读取 {} 失败: {e}", path.display()))?;
    let parsed: NotifyConfigFile = serde_json::from_str(&text).map_err(|e| {
        anyhow::anyhow!(
            "解析 {} 失败: {e}。下一步：这个文件应该是 paper_notify.py 能读的 JSON（单个对象或对象数组），\
            如果是手工改坏的，可以用 `quantbrew notify off --yes` 删掉后用 `quantbrew notify set` 重新生成",
            path.display()
        )
    })?;
    Ok(match parsed {
        NotifyConfigFile::Single(c) => vec![c],
        NotifyConfigFile::Multiple(cs) => cs,
    })
}

/// url 打码：只显示末尾 8 个字符（不足 8 个字符时全部打码，不暴露长度信息之外的
/// 任何内容）。
fn mask_url(url: &str) -> String {
    let chars: Vec<char> = url.chars().collect();
    let n = chars.len();
    if n <= 8 {
        "*".repeat(n)
    } else {
        let tail: String = chars[n - 8..].iter().collect();
        format!("...{tail}")
    }
}

fn mask_secret(secret: &Option<String>) -> &'static str {
    if secret.as_ref().is_some_and(|s| !s.is_empty()) {
        "已设置（打码）"
    } else {
        "未设置"
    }
}

fn require_repo_root() -> anyhow::Result<()> {
    if !Path::new("scripts/paper_notify.py").exists() {
        anyhow::bail!(
            "当前工作目录下找不到 scripts/paper_notify.py。下一步：`quantbrew notify` 必须在仓库根目录下运行\
            （跟 `quantbrew add-symbol`/`quantbrew paper step` 等既有命令的相对路径约定一致）。"
        );
    }
    Ok(())
}

/// `quantbrew notify set --type <T> --url <U> [--secret <S>]`：整体覆盖写
/// `scripts/notify_config.json`（单个对象，不是数组——只管理一个渠道；如果之前
/// 手工维护了多渠道数组，这个命令会把它替换成单渠道，属于预期行为，`set` 本来
/// 就是"设置我要用的这一个"，不是"追加一个"）。
pub fn set_cmd(kind: &str, url: &str, secret: Option<&str>) -> anyhow::Result<()> {
    require_repo_root()?;

    if !VALID_TYPES.contains(&kind) {
        anyhow::bail!(
            "非法的 --type \"{kind}\"。下一步：只支持 {} 这四种（跟 scripts/paper_notify.py 的 SENDERS 注册表一致）。",
            VALID_TYPES.join("/")
        );
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        anyhow::bail!("非法的 --url（必须以 http:// 或 https:// 开头）。下一步：检查是不是漏了协议前缀。");
    }

    let channel = NotifyChannel {
        kind: kind.to_string(),
        url: url.to_string(),
        secret: secret.map(|s| s.to_string()),
    };
    let json = serde_json::to_string_pretty(&channel).context_msg("序列化配置失败")?;
    let path = config_path();
    std::fs::write(path, format!("{json}\n")).map_err(|e| anyhow::anyhow!("写入 {} 失败: {e}", path.display()))?;
    set_permissions_600(path)?;

    println!("已写入 {}（权限已设为 600）：", path.display());
    println!("  type: {kind}");
    println!("  url:  {}", mask_url(url));
    println!("  secret: {}", mask_secret(&channel.secret));
    println!("下一步：`quantbrew notify test` 发一条测试消息确认真的能收到。");
    Ok(())
}

#[cfg(unix)]
fn set_permissions_600(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let perms = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(path, perms).map_err(|e| anyhow::anyhow!("设置 {} 权限为 600 失败: {e}", path.display()))
}

#[cfg(not(unix))]
fn set_permissions_600(_path: &Path) -> anyhow::Result<()> {
    // 非 unix 平台没有对应的权限位概念（部署目标是 Linux，见 SPEC-M13-增量.md §1），
    // 这里不报错也不假装设置成功——静默跳过，`set` 的其余行为不受影响。
    Ok(())
}

/// `quantbrew notify show`：显示当前配置，url/secret 打码。
pub fn show_cmd() -> anyhow::Result<()> {
    require_repo_root()?;
    let channels = read_channels()?;
    if channels.is_empty() {
        println!("未配置任何通知渠道。下一步：`quantbrew notify set --type <feishu|dingtalk|bark|generic> --url <URL>`");
        return Ok(());
    }
    println!("已配置 {} 个通知渠道（{}）：", channels.len(), config_path().display());
    for (i, ch) in channels.iter().enumerate() {
        println!("  [{}] type: {}", i + 1, ch.kind);
        println!("      url:  {}", mask_url(&ch.url));
        println!("      secret: {}", mask_secret(&ch.secret));
    }
    Ok(())
}

/// `quantbrew notify off [--yes]`：删除配置文件。无交互 CLI 的既有惯例
/// （`--confirm-events`/`--rebase`/`--force-deploy`）——"确认后删除"用显式 flag
/// 实现，不做 stdin y/n 交互式确认（`main.rs` 顶部文档：CLI 无交互）。
pub fn off_cmd(yes: bool) -> anyhow::Result<()> {
    require_repo_root()?;
    let path = config_path();
    if !path.exists() {
        println!("{} 本来就不存在，无需删除（幂等）。", path.display());
        return Ok(());
    }
    let channels = read_channels().unwrap_or_default();
    if !yes {
        println!("将删除 {}，当前包含 {} 个渠道：", path.display(), channels.len());
        for ch in &channels {
            println!("  - type: {}  url: {}", ch.kind, mask_url(&ch.url));
        }
        anyhow::bail!("未加 --yes，不会真的删除。下一步：确认无误后加 `--yes` 重跑。");
    }
    std::fs::remove_file(path).map_err(|e| anyhow::anyhow!("删除 {} 失败: {e}", path.display()))?;
    println!("已删除 {}。", path.display());
    Ok(())
}

/// `quantbrew notify test`：子进程调用 `scripts/paper_notify.py`（Rust 侧不做
/// HTTP，同 `add-symbol` 对 `process_m3_target.py` 的范式）发一条真实测试消息。
/// 用 `snapshot` 子命令（而不是 `blocked`/`error`）——那两个子命令的措辞固定是
/// "需人工确认"/"出错告警"，拿来发"纯连通性测试"会显得像真的出了状况；`snapshot`
/// 走正常的"日报"措辞，构造一条最小的合成台账记录（空持仓、无成交、无计划）传给
/// 它，发出来的消息形态跟真实的每日快照一致，最贴近"测试环境是否配置正确"这件事
/// 本身要验证的东西。
pub fn test_cmd() -> anyhow::Result<()> {
    require_repo_root()?;
    let channels = read_channels()?;
    if channels.is_empty() {
        anyhow::bail!(
            "未配置任何通知渠道，没有可测试的对象。下一步：先 `quantbrew notify set --type <类型> --url <URL>`。"
        );
    }

    // 项目内核禁止依赖系统时钟（workspace `chrono` 依赖故意不开 "clock" 特性，
    // 见 Cargo.toml 注释），`Local::now()`/`Utc::now()` 在这个 workspace 里根本
    // 编译不过——这里只是给一条"测试消息"造一个看起来合理的日期，不是回测内核的
    // 一部分，所以绕开 chrono 的 clock 特性，直接用 `std::time::SystemTime`
    // （标准库，不受那条红线约束）算出"今天"，再用 `NaiveDate`（纯日历运算，
    // 不需要 clock 特性）转换。
    let unix_days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0) as i64;
    let today = chrono::NaiveDate::from_ymd_opt(1970, 1, 1)
        .expect("1970-01-01 是合法日期")
        + chrono::Duration::days(unix_days);
    let fake_entry = serde_json::json!({
        "date": today.format("%Y-%m-%d").to_string(),
        "equity": 100000.0,
        "cash": 100000.0,
        "positions": {},
        "fills_today": [],
        "planned_orders": [],
        "corporate_events_today": [],
        "risk_events_today": [],
        "data_fingerprint": "quantbrew-notify-test",
        "benchmark_equity": serde_json::Value::Null,
    });
    let tmp_ledger = std::env::temp_dir().join(format!("quantbrew-notify-test-{}.jsonl", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp_ledger).map_err(|e| anyhow::anyhow!("创建临时台账文件失败: {e}"))?;
        writeln!(f, "{fake_entry}").map_err(|e| anyhow::anyhow!("写入临时台账文件失败: {e}"))?;
    }

    let output = Command::new("python3")
        .arg("scripts/paper_notify.py")
        .arg("snapshot")
        .arg("--ledger")
        .arg(&tmp_ledger)
        .arg("--config")
        .arg(NOTIFY_CONFIG_PATH)
        .arg("--title")
        .arg("QuantBrew 测试消息")
        .output();

    let _ = std::fs::remove_file(&tmp_ledger);

    let output = output.map_err(|e| {
        anyhow::anyhow!("调用 python3 scripts/paper_notify.py 失败: {e}。下一步：确认 python3 已安装并在 PATH 中（`which python3`）。")
    })?;

    // 打码纪律的关键决定：**不把子进程的原始 stdout/stderr 转发给用户**，哪怕先做
    // 一遍字符串替换"擦掉"已知的 url/secret 全量子串也不够——实测发现
    // `paper_notify.py` 自己的 `dispatch()` 打印的是 `url[:60]`（前 60 个字符的
    // 前缀，不是完整 url），对完整 url 做精确字符串替换根本匹配不上这段被截断的
    // 前缀，等于白打码（这是本milestone 实测过程中真实踩到的漏洞，不是纸面担忧）。
    // 与其去猜"脚本这次到底截了多少个字符、下次会不会变"，不如干脆不转发它的原始
    // 文本——终端只打印我们自己从**已经读到手的配置**重新拼出来的摘要行（type +
    // 我们自己算的 `mask_url`），敏感值的展示形态完全由这一侧控制，不依赖对方的
    // 输出格式；退出码仍然如实反映"是否发送成功"。真正要看完整原始日志（含未打码
    // 的调试信息）用户可以自己直接跑 `python3 scripts/paper_notify.py ...`——那是
    // 用户自己主动选择在自己的终端里看，不是 `quantbrew` 替他打印出来。
    let ok = output.status.success();
    println!("测试消息{}发送到 {} 个渠道：", if ok { "已" } else { "尝试" }, channels.len());
    for ch in &channels {
        println!("  - type: {}  url: {}", ch.kind, mask_url(&ch.url));
    }
    if ok {
        println!("全部渠道发送成功（退出码 0）。");
        Ok(())
    } else {
        anyhow::bail!(
            "至少一个渠道发送失败（scripts/paper_notify.py 退出码 {}）。下一步：详细原始日志（含具体 HTTP 错误）\
            没有转发到这里显示，因为其中可能包含未打码的 url 片段——如需排查，自行运行\
            `python3 scripts/paper_notify.py snapshot --ledger <台账> --config {NOTIFY_CONFIG_PATH}` 手动查看。",
            output.status
        );
    }
}

/// 极小的 `anyhow::Context`-like 帮助函数，避免为一次性场景引入 `.context()` 的
/// trait 导入噪声（`serde_json::Error` 已经实现 `std::error::Error`，直接
/// `map_err` 手写更直接）。
trait ContextMsg<T> {
    fn context_msg(self, msg: &str) -> anyhow::Result<T>;
}

impl<T, E: std::fmt::Display> ContextMsg<T> for Result<T, E> {
    fn context_msg(self, msg: &str) -> anyhow::Result<T> {
        self.map_err(|e| anyhow::anyhow!("{msg}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `std::env::current_dir`/`set_current_dir` 是进程级全局状态（Rust 的
    /// `#[test]` 默认多线程并行跑），这里凡是要切目录的测试都必须先拿到这把锁，
    /// 不然线程 A 切到自己的临时目录、线程 B 也切到它自己的临时目录，两者互相
    /// 覆盖，读到的是"另一个测试的相对路径"——踩过这个坑（第一版没加锁，
    /// `read_channels_parses_array_shape`/`off_without_yes_refuses_to_delete_existing_config`
    /// 等测试并行跑时随机失败），所以显式序列化。
    static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn mask_url_shows_only_last_8_chars() {
        assert_eq!(mask_url("https://open.feishu.cn/open-apis/bot/v2/hook/1234567890abcdef"), "...90abcdef");
    }

    #[test]
    fn mask_url_fully_masks_short_urls() {
        assert_eq!(mask_url("http://a"), "********");
    }

    #[test]
    fn mask_secret_never_reveals_content() {
        assert_eq!(mask_secret(&Some("supersecret".to_string())), "已设置（打码）");
        assert_eq!(mask_secret(&None), "未设置");
        assert_eq!(mask_secret(&Some(String::new())), "未设置");
    }

    // 注：早期实现里有一个 `redact()` 函数，试图对 `paper_notify.py` 子进程的原始
    // stdout/stderr 做"精确匹配已知 url/secret 全量子串再替换"——实测发现这个思路
    // 本身不可靠：`paper_notify.py` 的 `dispatch()` 打印的是 `url[:60]`（截断前缀，
    // 不是完整 url），精确子串匹配对截断后的文本根本匹配不上，等于白打码。修法是
    // 干脆不转发子进程的原始输出（见 `test_cmd` 现在的实现和其文档注释），所以这里
    // 不再需要一个"redact 任意文本"的函数/测试——`mask_url_shows_only_last_8_chars`
    // 等测试已经覆盖了"我们自己拼摘要行时用的打码函数是对的"这件事。

    #[test]
    fn read_channels_parses_single_object_shape() {
        let _cwd_lock = CWD_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("qb-notify-test-single-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd_guard = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        std::fs::create_dir_all("scripts").unwrap();
        std::fs::write("scripts/paper_notify.py", "# stub for require_repo_root").unwrap();
        std::fs::write(
            NOTIFY_CONFIG_PATH,
            r#"{"type": "generic", "url": "https://example.com/webhook"}"#,
        )
        .unwrap();

        let channels = read_channels().unwrap();
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].kind, "generic");

        std::env::set_current_dir(&cwd_guard).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn read_channels_parses_array_shape() {
        let _cwd_lock = CWD_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("qb-notify-test-array-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd_guard = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        std::fs::create_dir_all("scripts").unwrap();
        std::fs::write("scripts/paper_notify.py", "# stub").unwrap();
        std::fs::write(
            NOTIFY_CONFIG_PATH,
            r#"[{"type": "bark", "url": "https://api.day.app/key"}, {"type": "generic", "url": "https://example.com/x", "secret": "s"}]"#,
        )
        .unwrap();

        let channels = read_channels().unwrap();
        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].kind, "bark");
        assert_eq!(channels[1].secret.as_deref(), Some("s"));

        std::env::set_current_dir(&cwd_guard).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn set_then_show_round_trips_and_masks_output() {
        let _cwd_lock = CWD_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("qb-notify-test-roundtrip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd_guard = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        std::fs::create_dir_all("scripts").unwrap();
        std::fs::write("scripts/paper_notify.py", "# stub").unwrap();

        set_cmd("feishu", "https://open.feishu.cn/open-apis/bot/v2/hook/abcdef1234567890", Some("mysecret")).unwrap();
        let channels = read_channels().unwrap();
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].kind, "feishu");
        assert_eq!(channels[0].secret.as_deref(), Some("mysecret"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(config_path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "文件权限应该是 600");
        }

        std::env::set_current_dir(&cwd_guard).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn set_rejects_unknown_type_and_bad_url() {
        let _cwd_lock = CWD_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("qb-notify-test-invalid-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd_guard = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        std::fs::create_dir_all("scripts").unwrap();
        std::fs::write("scripts/paper_notify.py", "# stub").unwrap();

        assert!(set_cmd("wechat", "https://example.com", None).is_err());
        assert!(set_cmd("feishu", "ftp://example.com", None).is_err());
        assert!(!config_path().exists(), "校验失败不应该写文件");

        std::env::set_current_dir(&cwd_guard).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn off_is_idempotent_when_nothing_configured() {
        let _cwd_lock = CWD_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("qb-notify-test-off-idempotent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd_guard = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        std::fs::create_dir_all("scripts").unwrap();
        std::fs::write("scripts/paper_notify.py", "# stub").unwrap();

        assert!(off_cmd(true).is_ok());
        assert!(off_cmd(false).is_ok());

        std::env::set_current_dir(&cwd_guard).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn off_without_yes_refuses_to_delete_existing_config() {
        let _cwd_lock = CWD_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("qb-notify-test-off-refuse-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd_guard = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        std::fs::create_dir_all("scripts").unwrap();
        std::fs::write("scripts/paper_notify.py", "# stub").unwrap();
        set_cmd("generic", "https://example.com/hook", None).unwrap();

        assert!(off_cmd(false).is_err(), "没有 --yes 不应该真的删除");
        assert!(config_path().exists(), "文件应该还在");
        assert!(off_cmd(true).is_ok());
        assert!(!config_path().exists());

        std::env::set_current_dir(&cwd_guard).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn test_cmd_gives_friendly_error_when_unconfigured() {
        let _cwd_lock = CWD_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("qb-notify-test-unconfigured-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd_guard = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        std::fs::create_dir_all("scripts").unwrap();
        std::fs::write("scripts/paper_notify.py", "# stub").unwrap();

        let err = test_cmd().unwrap_err();
        assert!(format!("{err:#}").contains("未配置任何通知渠道"), "{err:#}");

        std::env::set_current_dir(&cwd_guard).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }
}
