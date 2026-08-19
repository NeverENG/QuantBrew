#!/usr/bin/env python3
"""
M12：每日模拟盘 webhook 通知。纯标准库（urllib/hmac/hashlib/base64），无第三方依赖。

用户需求原话："不想每天开电脑，要推送"——scripts/paper_daily.sh 每天串联
daily_update.py + `quantbrew paper step`，本脚本把三种结局都推送出去，
不需要人守着终端看退出码。

四个子命令，前三个对应 daily_update.py（进而 paper_daily.sh）的三种结局，第四个
（M15）是不带任何模拟盘假设的**通用推送器**——任何调用方（包括跨仓库的
QuantScout、QuantBrew 自己的 shell 包装脚本）拿到一段文本就能推：
    snapshot  退出码0（成功）：推送台账最后一条记录的当日快照
    blocked   退出码1（新公司行为事件拦停）：推送"需人工确认"告警 + 确认命令
    error     退出码2（真错误）：推送错误告警 + 日志尾部
    text      通用：--title 指定标题，正文从 stdin 读，原样（超长截断）推送

用法：
    python3 scripts/paper_notify.py snapshot --ledger paper_ledger/ledger.jsonl
    python3 scripts/paper_notify.py blocked < daily_update_output.json
    python3 scripts/paper_notify.py error    < daily_update_or_paper_step_output.log
    python3 scripts/paper_notify.py text --title "QuantScout 侦察简报" < 简报.txt
    python3 scripts/paper_notify.py snapshot --dry-run          # 只打印将发送的内容，不真发
    python3 scripts/paper_notify.py snapshot --config /path/to/notify_config.json

blocked/error/text 三个子命令从 **stdin** 读取正文（daily_update.py 的 JSON 输出、
日志文本，或任意调用方自己组装好的简报文本），不走命令行参数——避免长文本 / JSON
特殊字符在 shell 里转义出错。`text` 子命令**完全复用**既有的渠道配置加载
（`load_channels`）、打码约定和四种适配（`SENDERS`/`dispatch`）——不是重新实现
一套推送逻辑，只是换了一种"正文从哪来"（直接的一段纯文本，而不是格式化过的
台账/日志），所以任何新调用方要接通知，写"生成一段文本 → 管道给这个子命令"即可，
不需要碰 `paper_notify.py` 内部一行代码，更不需要跨仓库引入 Python 依赖。
`text` 子命令的正文有长度上限保护：各 IM 平台对单条消息都有长度限制（飞书自定义
机器人文本消息官方文档写的上限约 3 万字符），但"约等于上限"不代表贴着上限发送是
好习惯（消息越长，在聊天软件里的可读性越差，多数场景也用不到那么长）——保守截到
4000 字符，超出部分丢弃并在末尾注明"…已截断（原文 N 字符）"，不会让调用方以为
完整内容发出去了。

配置（webhook 目标）优先级：--config 指定的文件 > 环境变量
NOTIFY_TYPE/NOTIFY_URL/NOTIFY_SECRET（单一渠道）> 默认路径
scripts/notify_config.json（不存在则视为"未配置"）。

scripts/notify_config.json 可以是单个对象或对象数组（多个渠道会全部收到通知）：
    {"type": "feishu", "url": "https://open.feishu.cn/open-apis/bot/v2/hook/xxx"}
    [
      {"type": "feishu",   "url": "...", "secret": "可选，飞书机器人的签名校验密钥"},
      {"type": "dingtalk", "url": "https://oapi.dingtalk.com/robot/send?access_token=xxx",
       "secret": "可选，钉钉机器人的加签密钥（SEC开头）"},
      {"type": "bark",     "url": "https://api.day.app/你的Key"},
      {"type": "generic",  "url": "https://example.com/webhook"}
    ]

**未配置任何渠道时全部子命令静默跳过、退出码 0**（不报错，不打印）——保持
"没配置通知就当没这回事"的现有行为；--dry-run 例外，会明确打印"未配置任何渠道"，
因为 --dry-run 的使用场景就是"我在测配置"，此时沉默是没用的。
"""
import argparse
import base64
import datetime
import hashlib
import hmac
import json
import math
import os
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_CONFIG_PATH = SCRIPT_DIR / 'notify_config.json'
HEADERS = {'User-Agent': 'Mozilla/5.0 QuantBrew-paper-notify'}
TITLE_DEFAULT = 'QuantBrew 模拟盘'


# ------------------------------------------------------------ 配置加载 --

def load_channels(config_path=None):
    """返回渠道列表 [{'type','url','secret'?,...}, ...]；无配置时返回 []（静默跳过）。"""
    if config_path:
        path = Path(config_path)
        if not path.exists():
            print(f"[paper_notify] 指定的 --config 文件不存在: {path}", file=sys.stderr)
            return []
        data = json.loads(path.read_text(encoding='utf-8'))
        return data if isinstance(data, list) else [data]

    t, u, s = os.environ.get('NOTIFY_TYPE'), os.environ.get('NOTIFY_URL'), os.environ.get('NOTIFY_SECRET')
    if t and u:
        ch = {'type': t, 'url': u}
        if s:
            ch['secret'] = s
        return [ch]

    if DEFAULT_CONFIG_PATH.exists():
        data = json.loads(DEFAULT_CONFIG_PATH.read_text(encoding='utf-8'))
        return data if isinstance(data, list) else [data]

    return []


# ------------------------------------------------------------ 消息格式化 --

def _fmt_money(x):
    try:
        return f"{float(x):,.2f}"
    except (TypeError, ValueError):
        return str(x)


WEEKDAY_CN = ['一', '二', '三', '四', '五', '六', '日']


def _parse_date(date_str):
    return datetime.datetime.strptime(date_str, '%Y-%m-%d').date()


def _next_trading_day(d):
    """近似值：只跳过周末，不含法定节假日（脚本里没有交易日历可查）。多数情况下
    准——除了法定假期前后几天可能偏差 1-2 个自然日，通知文案里标"预计"/不承诺精确。"""
    d2 = d + datetime.timedelta(days=1)
    while d2.weekday() >= 5:  # 5=Sat, 6=Sun
        d2 += datetime.timedelta(days=1)
    return d2


def _fmt_date_weekday(d):
    return f"{d.isoformat()} 周{WEEKDAY_CN[d.weekday()]}"


def _estimate_next_rebalance(record_date, ledger_history, rebalance_days):
    """粗略估算下次调仓日期：从台账历史里找"最近一次有实际成交(fills_today非空)"
    的那一天，用它在台账里的位置和当前记录的位置之差近似"已过去几个交易日"，
    跟配置的 rebalance_days 比较算出还差几个交易日，再按 7/5 粗略换算成自然日
    （不是精确交易日历）。返回 (估算日期对象 or None, 说明字符串)。"""
    if not rebalance_days or rebalance_days <= 0:
        return None, None
    dates = [r.get('date') for r in ledger_history]
    try:
        cur_idx = dates.index(record_date)
    except ValueError:
        cur_idx = len(dates) - 1

    last_fill_idx = None
    for i in range(cur_idx, -1, -1):
        if ledger_history[i].get('fills_today'):
            last_fill_idx = i
            break

    if last_fill_idx is None:
        # 台账里从没成交过，没有锚点可算"已经过去几天"——只能报配置的整体节奏
        return None, f"约 {rebalance_days} 个交易日内"

    trading_days_since = cur_idx - last_fill_idx
    remaining = max(rebalance_days - trading_days_since, 1)
    approx_calendar_days = round(remaining * 7 / 5)
    cur_date = _parse_date(record_date)
    est = cur_date + datetime.timedelta(days=approx_calendar_days)
    # 落到工作日上，看着更像个"交易日"（同样是近似，不含法定假期）
    while est.weekday() >= 5:
        est += datetime.timedelta(days=1)
    return est, None


def format_snapshot(record, prev_record, ledger_history=None, rebalance_days=None):
    lines = [f"📊 {TITLE_DEFAULT}日报 {record.get('date', '?')}"]

    # M19 D18 改进（docs/PROCESSING.md D18："暂估不是错，不声明才是错"）：Rust 侧
    # quantbrew paper step 已经在台账行里算好 provisional_symbols（当天在标的池里
    # 但查不到 bar 的标的，原因不区分——数据源滞后到货/停牌/退市，见
    # crates/qb-cli/src/paper/mod.rs::compute_stale_symbols 的文档），这里只是把
    # 已经算好的字段转成一行推送文案，不重新做任何判断。放在权益行之前——这是
    # "这次权益数字有多可信"的前置说明，应该先看到。
    provisional = record.get('provisional_symbols') or []
    if provisional:
        names = '、'.join(provisional)
        lines.append(f"⚠️ {len(provisional)} 个标的数据未到（{names}），今日权益为暂估值")

    equity = record.get('equity')
    cash = record.get('cash')
    bench = record.get('benchmark_equity')

    if equity is not None and prev_record and prev_record.get('equity') is not None:
        prev_eq = prev_record['equity']
        d = equity - prev_eq
        pct = (d / prev_eq * 100) if prev_eq else 0.0
        arrow = '📈' if d >= 0 else '📉'
        lines.append(f"{arrow} 权益：{_fmt_money(equity)} 元（较上一交易日 {d:+,.2f} / {pct:+.2f}%）")
    elif equity is not None:
        lines.append(f"权益：{_fmt_money(equity)} 元（台账首条记录，无环比可算）")

    if equity is not None and bench is not None:
        d_b = equity - bench
        pct_b = (d_b / bench * 100) if bench else 0.0
        rel = '跑赢' if d_b >= 0 else '跑输'
        lines.append(f"相对基准：{rel} {_fmt_money(abs(d_b))} 元（{pct_b:+.2f}%），基准权益 {_fmt_money(bench)} 元")

    if cash is not None:
        lines.append(f"现金：{_fmt_money(cash)} 元")

    fills = record.get('fills_today') or []
    if fills:
        lines.append("")
        lines.append(f"✅ 当日成交（{len(fills)} 笔）：")
        for f in fills:
            sym = f.get('symbol', '?')
            side = f.get('side', '?')
            shares = f.get('shares')
            price = f.get('price')
            fee = f.get('fee')
            shares_s = f"{shares:.2f}" if isinstance(shares, (int, float)) else str(shares)
            price_s = f"{price:.3f}" if isinstance(price, (int, float)) else str(price)
            fee_s = f"{fee:.2f}" if isinstance(fee, (int, float)) else str(fee)
            lines.append(f"  · {sym} {side} {shares_s}股 @ {price_s}  手续费 {fee_s}")

    ce = record.get('corporate_events_today') or []
    if ce:
        lines.append("")
        lines.append(f"🏢 当日公司行为（{len(ce)} 项）：")
        for e in ce:
            lines.append(f"  · {json.dumps(e, ensure_ascii=False)}")

    risk = record.get('risk_events_today') or []
    if risk:
        lines.append("")
        lines.append(f"⚠️ 当日风控干预（{len(risk)} 项）：")
        for e in risk:
            lines.append(f"  · {json.dumps(e, ensure_ascii=False)}")

    # 明日操作计划 —— 重点区块，永远显示（哪怕是"无调仓"，用户就是要看这个）。
    # 用户反馈"怕频繁交易累，要精确时间指引"：执行时间只在区块开头说一次，
    # 不在每笔订单上重复；计划为空时改成"下次调仓预计"而不是干巴巴的"无调仓"。
    planned = record.get('planned_orders') or []
    lines.append("")
    record_date = _parse_date(record.get('date'))
    if planned:
        next_day = _next_trading_day(record_date)
        lines.append(f"📋 明日操作计划（{len(planned)} 笔）：")
        lines.append(f"  ⏰ 明日（{_fmt_date_weekday(next_day)}）09:30 开盘后执行")
        for i, o in enumerate(planned, 1):
            sym = o.get('symbol', '?')
            side = o.get('side', '?')
            shares = o.get('shares')
            shares_s = f"{shares:.2f}" if isinstance(shares, (int, float)) else str(shares)
            lines.append(f"  {i}. {sym} {side} {shares_s} 股")
    else:
        est_date, est_text = _estimate_next_rebalance(record.get('date'), ledger_history or [record], rebalance_days)
        if est_date:
            lines.append(f"📋 今日无操作，下次调仓预计 {est_date.isoformat()} 前后")
        elif est_text:
            lines.append(f"📋 今日无操作，下次调仓预计 {est_text}")
        else:
            lines.append("📋 明日操作计划：（无调仓）")

    if rebalance_days:
        n_per_month = math.ceil(21 / rebalance_days)  # 一个交易月粗略按21个交易日算
        lines.append("")
        lines.append(f"📅 本策略约每 {rebalance_days} 个交易日调仓一次，月均操作 ≤{n_per_month} 次")

    return '\n'.join(lines)


def format_blocked(stdin_text):
    lines = ["🛑 QuantBrew 数据更新中止：检出新公司行为事件，需人工确认",
             "（账务安全优先——宁可停更一天，不可错账一笔）"]
    detail_lines = []
    try:
        data = json.loads(stdin_text) if stdin_text.strip() else {}
        for code, r in data.items():
            if isinstance(r, dict) and r.get('status') == 'blocked_new_events':
                evs = r.get('new_events', [])
                for e in evs:
                    detail_lines.append(
                        f"  · {code}  {e.get('ex_date')}  cash_per_share={e.get('cash_per_share')}  "
                        f"share_ratio={e.get('share_ratio')}  ({e.get('kind')})")
    except (json.JSONDecodeError, AttributeError):
        pass
    if detail_lines:
        lines.append("")
        lines.append("检出的新事件：")
        lines.extend(detail_lines)
    lines.append("")
    lines.append("下一步：核对公司公告确认无误后运行：")
    lines.append("  python3 scripts/daily_update.py --confirm-events")
    lines.append("（--confirm-events 会放行本次运行里全部标的的新事件，确认单个标的时")
    lines.append(" 请只点名该标的，例如 `daily_update.py 510500 --confirm-events`）")
    return '\n'.join(lines)


def format_error(stdin_text):
    lines = ["🔥 QuantBrew 模拟盘流水线出错（数据更新或 paper step 失败）"]
    tail = [l for l in stdin_text.splitlines() if l.strip()][-15:]
    if tail:
        lines.append("")
        lines.append("日志尾部：")
        lines.extend(f"  {l}" for l in tail)
    return '\n'.join(lines)


TEXT_TRUNCATE_LIMIT = 4000  # 字符数，不是字节数；见模块 docstring 的理由


def truncate_for_send(text, limit=TEXT_TRUNCATE_LIMIT):
    """`text` 子命令用：超过 limit 字符就截断，末尾换成"…已截断"提示而不是让
    调用方误以为完整内容送达了。截断点给提示语本身留出空间，不会截完再拼接
    导致总长度反而超过 limit。"""
    if len(text) <= limit:
        return text
    marker = f"\n…已截断（原文 {len(text)} 字符，超出 {limit} 字符上限）"
    cut = max(limit - len(marker), 0)
    return text[:cut] + marker


# ------------------------------------------------------------ 发送适配 --

def _post_json(url, body, dry_run, label):
    payload = json.dumps(body, ensure_ascii=False)
    if dry_run:
        print(f"[dry-run:{label}] POST {url}")
        print(f"[dry-run:{label}] Content-Type: application/json")
        print(f"[dry-run:{label}] body:\n{json.dumps(body, ensure_ascii=False, indent=2)}")
        return True, '(dry-run，未真发)'
    req = urllib.request.Request(
        url, data=payload.encode('utf-8'),
        headers={**HEADERS, 'Content-Type': 'application/json'}, method='POST')
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            return True, resp.read().decode('utf-8', errors='replace')
    except urllib.error.HTTPError as ex:
        return False, f"HTTP {ex.code}: {ex.read().decode('utf-8', errors='replace')}"
    except Exception as ex:
        return False, str(ex)


def _get(url, dry_run, label):
    if dry_run:
        print(f"[dry-run:{label}] GET {url}")
        return True, '(dry-run，未真发)'
    req = urllib.request.Request(url, headers=HEADERS, method='GET')
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            return True, resp.read().decode('utf-8', errors='replace')
    except urllib.error.HTTPError as ex:
        return False, f"HTTP {ex.code}: {ex.read().decode('utf-8', errors='replace')}"
    except Exception as ex:
        return False, str(ex)


def send_feishu(channel, title, text, dry_run):
    """飞书自定义机器人：text 消息，webhook 地址形如
    https://open.feishu.cn/open-apis/bot/v2/hook/xxx 。可选 secret 走飞书官方
    签名校验算法：sign = base64(hmac_sha256(key=f"{timestamp}\\n{secret}", msg=b""))。"""
    body = {"msg_type": "text", "content": {"text": text}}
    secret = channel.get('secret')
    if secret:
        timestamp = str(int(time.time()))
        string_to_sign = f'{timestamp}\n{secret}'
        hmac_code = hmac.new(string_to_sign.encode('utf-8'), digestmod=hashlib.sha256).digest()
        body['timestamp'] = timestamp
        body['sign'] = base64.b64encode(hmac_code).decode('utf-8')
    return _post_json(channel['url'], body, dry_run, 'feishu')


def dingtalk_sign(secret, timestamp_ms):
    """钉钉自定义机器人加签算法（官方文档）：
    stringToSign = f"{timestamp}\\n{secret}"；
    sign = urlencode(base64(hmac_sha256(key=secret, msg=stringToSign)))。
    对照官方 Java/Python 示例校验过（见测试报告）。"""
    string_to_sign = f'{timestamp_ms}\n{secret}'
    hmac_code = hmac.new(secret.encode('utf-8'), string_to_sign.encode('utf-8'), digestmod=hashlib.sha256).digest()
    return urllib.parse.quote_plus(base64.b64encode(hmac_code))


def send_dingtalk(channel, title, text, dry_run):
    """钉钉自定义机器人：text 消息，webhook 地址形如
    https://oapi.dingtalk.com/robot/send?access_token=xxx 。可选 secret（"加签"）时，
    需要在 url 上追加 &timestamp=<毫秒时间戳>&sign=<签名> 。"""
    url = channel['url']
    secret = channel.get('secret')
    if secret:
        timestamp_ms = str(round(time.time() * 1000))
        sign = dingtalk_sign(secret, timestamp_ms)
        sep = '&' if '?' in url else '?'
        url = f"{url}{sep}timestamp={timestamp_ms}&sign={sign}"
    body = {"msgtype": "text", "text": {"content": f"{title}\n{text}"}}
    return _post_json(url, body, dry_run, 'dingtalk')


def send_bark(channel, title, text, dry_run):
    """Bark（iOS 推送）：GET 请求，url 路径里带 URL-encode 过的 title/body。
    channel['url'] 是 Bark 服务器 + Key 的前缀，例如 https://api.day.app/你的Key
    （不带尾部斜杠也行，脚本会补）。可选 channel['params']（dict）追加为 query
    string，例如 {"group": "quantbrew", "level": "timeSensitive"}。"""
    base = channel['url'].rstrip('/')
    url = f"{base}/{urllib.parse.quote(title)}/{urllib.parse.quote(text)}"
    params = channel.get('params')
    if params:
        url = f"{url}?{urllib.parse.urlencode(params)}"
    return _get(url, dry_run, 'bark')


def send_generic(channel, title, text, dry_run):
    """generic：POST 原始 JSON，{"title":..., "text":..., "timestamp":...}，
    额外字段可在 channel['extra']（dict）里指定，会一并合并进 body。"""
    body = {'title': title, 'text': text, 'timestamp': int(time.time())}
    body.update(channel.get('extra') or {})
    return _post_json(channel['url'], body, dry_run, 'generic')


SENDERS = {
    'feishu': send_feishu,
    'dingtalk': send_dingtalk,
    'bark': send_bark,
    'generic': send_generic,
}


def dispatch(channels, title, text, dry_run):
    if not channels:
        if dry_run:
            print("[dry-run] 未配置任何通知渠道（--config 未指定、NOTIFY_TYPE/NOTIFY_URL "
                  "未设置、且 scripts/notify_config.json 不存在）——没有可预览的载荷。")
        return 0  # 静默跳过，不是错误

    any_failed = False
    for ch in channels:
        ctype = ch.get('type')
        sender = SENDERS.get(ctype)
        if not sender:
            print(f"[paper_notify] 未知的渠道类型 '{ctype}'，跳过", file=sys.stderr)
            any_failed = True
            continue
        ok, info = sender(ch, title, text, dry_run)
        if not dry_run:
            status = '成功' if ok else '失败'
            print(f"[paper_notify] {ctype} -> {ch.get('url', '')[:60]}... {status}: {info[:200]}")
        if not ok:
            any_failed = True
    return 1 if any_failed else 0


# ------------------------------------------------------------ 台账读取 --

def read_ledger_history(ledger_path):
    """返回台账全部记录（按日期顺序，跟文件里的追加顺序一致）；不存在/为空返回 []。
    "下次调仓预计"要在历史里往回找最近一次成交，所以不能只读最后两行。"""
    path = Path(ledger_path)
    if not path.exists():
        return []
    lines = [l for l in path.read_text(encoding='utf-8').splitlines() if l.strip()]
    return [json.loads(l) for l in lines]


# ------------------------------------------------------------ main --

def main():
    parser = argparse.ArgumentParser(description='M12 模拟盘 webhook 通知 + M15 通用文本推送')
    parser.add_argument('subcommand', choices=['snapshot', 'blocked', 'error', 'text'])
    parser.add_argument('--ledger', default='paper_ledger/ledger.jsonl',
                         help='snapshot 子命令用：台账文件路径')
    parser.add_argument('--config', default=None, help='通知配置文件路径（默认见脚本说明）')
    # 默认改成 None（而不是直接等于 TITLE_DEFAULT）是为了让 text 子命令能区分
    # "用户没传 --title" 和 "用户就是想用这个默认标题"——text 是通用推送器，
    # "QuantBrew 模拟盘"这个默认标题对它没有意义，必须要求调用方显式给一个。
    # snapshot/blocked/error 三个既有子命令的行为不变：不传时仍然退回 TITLE_DEFAULT。
    parser.add_argument('--title', default=None)
    parser.add_argument('--rebalance-days', type=int, default=None,
                         help='snapshot 子命令用：策略的 rebalance_days（来自 paper.toml 的 '
                              '[strategy] 段），用来估算"下次调仓预计"和月均操作频率；'
                              '不传就跳过这两处文案（无法凭空估算）')
    parser.add_argument('--dry-run', action='store_true', help='只打印将发送的内容，不真发请求')
    args = parser.parse_args()

    channels = load_channels(args.config)
    title_prefix = args.title if args.title is not None else TITLE_DEFAULT

    if args.subcommand == 'snapshot':
        history = read_ledger_history(args.ledger)
        if not history:
            print(f"[paper_notify] 台账 {args.ledger} 不存在或为空，无法生成快照通知", file=sys.stderr)
            sys.exit(1)
        last, prev = history[-1], (history[-2] if len(history) >= 2 else None)
        text = format_snapshot(last, prev, ledger_history=history, rebalance_days=args.rebalance_days)
        title = f"{title_prefix}日报 {last.get('date', '')}"
    elif args.subcommand == 'blocked':
        stdin_text = sys.stdin.read() if not sys.stdin.isatty() else ''
        text = format_blocked(stdin_text)
        title = f"{title_prefix}：需人工确认"
    elif args.subcommand == 'error':
        stdin_text = sys.stdin.read() if not sys.stdin.isatty() else ''
        text = format_error(stdin_text)
        title = f"{title_prefix}：出错告警"
    else:  # text —— 通用推送器（M15）：不预设任何场景，正文原样（截断保护）推送
        if not args.title:
            print("[paper_notify] text 子命令需要 --title（通用推送器不预设标题，"
                  "例如 --title \"QuantScout 侦察简报\"）", file=sys.stderr)
            sys.exit(2)
        stdin_text = sys.stdin.read() if not sys.stdin.isatty() else ''
        if not stdin_text.strip():
            # 空正文当成调用方的失误（大概率是管道另一端没产出内容），不发一条
            # 空消息出去——但这不是"配置有问题"，也不该让上游调用脚本因此失败，
            # 所以退出码仍然是 0，只在 stderr 留一句提示，dry-run 下同样会看到。
            print("[paper_notify] stdin 正文为空，跳过发送（不是错误，只是没什么可发的）",
                  file=sys.stderr)
            sys.exit(0)
        text = truncate_for_send(stdin_text.rstrip('\n'))
        title = args.title

    if args.dry_run:
        print(f"=== 将发送的内容（title={title!r}）===")
        print(text)
        print("=== 各渠道请求详情 ===")

    rc = dispatch(channels, title, text, args.dry_run)
    sys.exit(rc)


if __name__ == '__main__':
    main()
