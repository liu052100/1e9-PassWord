//! 命令行参数定义（clap）。

use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

#[test]
fn integration_commands_parse() {
    for cmd in [
        "open-desktop",
        "agent install-autostart",
        "agent uninstall-autostart",
        "agent --detach",
        "update",
        "update --check --json",
        "--json update --yes",
    ] {
        Cli::try_parse_from(std::iter::once("pw").chain(cmd.split_whitespace())).unwrap();
    }
    assert!(Cli::try_parse_from(["pw", "agent", "--detach", "install-autostart"]).is_err());
    #[cfg(target_os = "linux")]
    Cli::try_parse_from(["pw", "setup-integration", "--remove"]).unwrap();
    #[cfg(windows)]
    for cmd in [
        &["installer", "finish", "--expect-version", "1.2.3"][..],
        &["installer", "remove"],
    ] {
        Cli::try_parse_from(std::iter::once("pw").chain(cmd.iter().copied())).unwrap();
    }
    #[cfg(windows)]
    assert!(Cli::try_parse_from(["pw", "installer", "finish"]).is_err());
}

/// 1e9-PassWord 命令行。
#[derive(Debug, Parser)]
#[command(
    name = "pw",
    version,
    about = "1e9-PassWord：自建端到端加密密码库",
    long_about = "1e9-PassWord：自建端到端加密密码库。\n\
                  密码库命令通过本机通道连后台的 pw agent；agent 没运行时会自动在后台启动。\n\
                  主密码只从终端无回显读取（或用 --password-stdin 从标准输入读一行），不接受命令行参数。"
)]
pub struct Cli {
    /// 输出 JSON（给脚本用）
    #[arg(long, global = true)]
    pub json: bool,
    /// 子命令
    #[command(subcommand)]
    pub command: Command,
}

/// 敏感度参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SensitivityArg {
    /// 普通：解锁后直接读
    Normal,
    /// 高敏感：每次读取都要本机确认
    High,
}

impl From<SensitivityArg> for pw_core::model::Sensitivity {
    fn from(s: SensitivityArg) -> Self {
        match s {
            SensitivityArg::Normal => Self::Normal,
            SensitivityArg::High => Self::High,
        }
    }
}

/// 读主密码的方式。
#[derive(Debug, Clone, Copy, Default, Args)]
pub struct PasswordInput {
    /// 从标准输入读一行作主密码（不回显的终端输入之外的唯一方式，给脚本和测试用）
    #[arg(long)]
    pub password_stdin: bool,
}

/// 子命令。
#[derive(Subcommand)]
pub enum Command {
    /// 检查并安装正式版更新（不连接 agent）
    Update {
        /// 只检查版本
        #[arg(long)]
        check: bool,
        /// 跳过安装前的确认
        #[arg(long)]
        yes: bool,
    },
    /// 第一台设备初始化（默认本地模式；--server 为同步模式）
    Init {
        /// 服务端地址（同步模式），如 https://vault.example.com
        #[arg(long)]
        server: Option<String>,
        /// `pw-server init` 打印的一次性初始化码（同步模式；不填会提示输入）
        #[arg(long)]
        setup_code: Option<String>,
        /// 本设备名（默认主机名）
        #[arg(long)]
        device_name: Option<String>,
        /// 主密码输入方式
        #[command(flatten)]
        pw: PasswordInput,
    },
    /// 新设备加入（同步模式）：得到配对码，在已有设备上批准
    Join {
        /// 服务端地址
        #[arg(long)]
        server: String,
        /// 本设备名（默认主机名）
        #[arg(long)]
        device_name: Option<String>,
        /// 只发出加入请求，不等待批准
        #[arg(long)]
        no_wait: bool,
        /// 主密码输入方式
        #[command(flatten)]
        pw: PasswordInput,
    },
    /// 解锁
    Unlock {
        /// 主密码输入方式
        #[command(flatten)]
        pw: PasswordInput,
    },
    /// 锁定
    Lock,
    /// 状态
    Status,
    /// 启动桌面程序或激活已有窗口
    OpenDesktop,
    /// 为当前用户注册浏览器原生消息主机和登录自启
    #[cfg(target_os = "linux")]
    SetupIntegration {
        /// 撤销注册并停止登录自启服务
        #[arg(long)]
        remove: bool,
    },
    /// Windows 安装程序内部使用：装好文件后收尾、卸载前撤销登记
    #[cfg(windows)]
    #[command(hide = true)]
    Installer {
        /// 步骤
        #[command(subcommand)]
        action: InstallerAction,
    },
    /// 列出条目（不显示值）
    Ls {
        /// 只看这个分组（名称或编号）
        #[arg(long, short)]
        group: Option<String>,
        /// 只看这个模板
        #[arg(long)]
        template: Option<String>,
        /// 只看带这个标签的
        #[arg(long)]
        tag: Option<String>,
        /// 列回收站
        #[arg(long)]
        trash: bool,
    },
    /// 搜索（标题、网址、标签、字段名，不搜备注和值）
    Search {
        /// 关键词
        query: String,
        /// 只搜这个分组
        #[arg(long, short)]
        group: Option<String>,
        /// 最多几条
        #[arg(long)]
        limit: Option<u32>,
    },
    /// 看条目详情（值隐藏）
    Show {
        /// 条目：编号、`分组/标题` 或唯一的标题
        item: String,
        /// 看某个历史版本
        #[arg(long)]
        version: Option<u64>,
    },
    /// 取一个字段的值
    Get {
        /// 引用：`pw://分组/条目/字段`（可省略 `pw://`）
        reference: String,
        /// 在终端里显示明文（输出不是终端时拒绝，除非条目打开了“AI 可读”）
        #[arg(long, conflicts_with = "copy")]
        reveal: bool,
        /// 复制到剪贴板，30 秒后清除
        #[arg(long)]
        copy: bool,
    },
    /// 新建条目
    Add(AddArgs),
    /// 修改条目
    Edit(EditArgs),
    /// 删除条目（放进回收站；--purge 彻底删除回收站里的条目）
    Rm {
        /// 条目
        item: String,
        /// 彻底删除（只对回收站里的条目）
        #[arg(long)]
        purge: bool,
        /// 不再确认
        #[arg(long, short)]
        yes: bool,
    },
    /// 历史版本
    History {
        /// 条目
        item: String,
    },
    /// 从回收站恢复，或回滚到某个历史版本
    Restore {
        /// 条目
        item: String,
        /// 回滚到的版本
        #[arg(long)]
        version: Option<u64>,
    },
    /// 回收站
    Trash,
    /// 当前一次性验证码
    Totp {
        /// 引用（`pw://分组/条目/字段`）或条目（取第一个验证码字段）
        target: String,
        /// 复制到剪贴板，30 秒后清除
        #[arg(long)]
        copy: bool,
    },
    /// 生成密码
    Gen(GenArgs),
    /// 带密钥执行命令：把 .pw.toml 和环境变量里的 pw:// 引用换成值，输出里的密钥值遮成 ***
    Run {
        /// 要执行的命令
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
    /// 把 .pw.toml 的引用换成明文写进文件（目标必须被 git 忽略）
    Env {
        /// 输出文件，如 .env
        #[arg(long)]
        out: PathBuf,
        /// 不在 git 仓库里时也写
        #[arg(long)]
        force: bool,
    },
    /// 从 1Password .1pux 导入
    Import {
        /// .1pux 文件
        file: PathBuf,
    },
    /// 导出加密备份文件（用主密码 + 额外密钥解）
    Export {
        /// 输出文件（建议扩展名 .1e9pw）
        #[arg(long)]
        out: PathBuf,
    },
    /// 设备管理（同步模式）
    #[command(subcommand)]
    Device(DeviceCmd),
    /// 管理或加入分组共享
    #[command(subcommand)]
    Share(ShareCmd),
    /// 访问日志
    Log {
        /// 只看这之后的（RFC 3339 时间，如 2026-12-14T00:00:00Z）
        #[arg(long)]
        since: Option<String>,
        /// 只看这个条目
        #[arg(long)]
        item: Option<String>,
        /// 最多几条
        #[arg(long)]
        limit: Option<u32>,
    },
    /// 模板
    #[command(subcommand)]
    Template(TemplateCmd),
    /// 分组
    #[command(subcommand)]
    Group(GroupCmd),
    /// 附件
    #[command(subcommand)]
    Attach(AttachCmd),
    /// 改主密码
    Passwd {
        /// 主密码输入方式
        #[command(flatten)]
        pw: PasswordInput,
    },
    /// 重新生成应急卡（HTML，用浏览器打印成 PDF）
    EmergencyKit {
        /// 输出文件
        #[arg(long, default_value = "1e9-PassWord-应急卡.html")]
        out: PathBuf,
    },
    /// 服务端：本地模式 ⇄ 同步模式
    #[command(subcommand)]
    Server(ServerCmd),
    /// 本地自动备份
    #[command(subcommand)]
    Backup(BackupCmd),
    /// 立即同步（同步模式）
    Sync,
    /// 后台代理
    #[command(args_conflicts_with_subcommands = true)]
    Agent {
        /// 管理当前用户的登录自启
        #[command(subcommand)]
        action: Option<AgentAction>,
        /// 在后台启动后立即返回
        #[arg(long)]
        detach: bool,
    },
    /// MCP 服务（默认 stdio）
    Mcp {
        /// 仅由本机 agent 托管，令牌经标准输入传入
        #[arg(long)]
        http: bool,
        /// 本机监听端口
        #[arg(long, requires = "http", value_parser = clap::value_parser!(u16).range(1024..))]
        port: Option<u16>,
    },
    /// 浏览器原生消息桥（由 Chrome / Edge 启动）
    NativeHost {
        /// Chrome 传进来的参数（扩展来源、窗口句柄）
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

/// `pw agent` 自启管理命令。
#[derive(Debug, Subcommand)]
pub enum AgentAction {
    /// 安装登录自启
    InstallAutostart,
    /// 取消登录自启
    UninstallAutostart,
}

/// `pw add`
#[derive(Args)]
pub struct AddArgs {
    /// 标题
    pub title: String,
    /// 分组（名称或编号；只有一个分组时可省略）
    #[arg(long, short)]
    pub group: Option<String>,
    /// 模板（login / api_key / database / server / ssh_key / secure_note 或自定义）
    #[arg(long, short, default_value = "login")]
    pub template: String,
    /// 网址（可多次）
    #[arg(long)]
    pub url: Vec<String>,
    /// 设字段：`显示名=值`（只用于非机密值；机密值请用 --secret / --generate）
    #[arg(long = "set", value_name = "显示名=值")]
    pub set: Vec<String>,
    /// 从终端无回显输入这个字段的值
    #[arg(long = "secret", value_name = "显示名")]
    pub secret: Vec<String>,
    /// 生成密码作为这个字段的值
    #[arg(long = "generate", value_name = "显示名")]
    pub generate: Vec<String>,
    /// 备注
    #[arg(long)]
    pub notes: Option<String>,
    /// 标签（可多次）
    #[arg(long)]
    pub tag: Vec<String>,
    /// 敏感度（默认按模板 / 分组）
    #[arg(long, value_enum)]
    pub sensitivity: Option<SensitivityArg>,
    /// AI 可读（MCP 和非终端也能取值）
    #[arg(long)]
    pub ai_readable: bool,
}

/// `pw edit`
#[derive(Args)]
pub struct EditArgs {
    /// 条目
    pub item: String,
    /// 新标题
    #[arg(long)]
    pub title: Option<String>,
    /// 设字段：`显示名=值`（没有就新增）
    #[arg(long = "set", value_name = "显示名=值")]
    pub set: Vec<String>,
    /// 从终端无回显输入这个字段的新值
    #[arg(long = "secret", value_name = "显示名")]
    pub secret: Vec<String>,
    /// 生成新密码作为这个字段的值
    #[arg(long = "generate", value_name = "显示名")]
    pub generate: Vec<String>,
    /// 删除字段
    #[arg(long = "remove-field", value_name = "显示名")]
    pub remove_field: Vec<String>,
    /// 替换网址列表（可多次）
    #[arg(long)]
    pub url: Vec<String>,
    /// 新备注
    #[arg(long)]
    pub notes: Option<String>,
    /// 替换标签（可多次）
    #[arg(long)]
    pub tag: Vec<String>,
    /// 敏感度
    #[arg(long, value_enum)]
    pub sensitivity: Option<SensitivityArg>,
    /// AI 可读
    #[arg(long)]
    pub ai_readable: Option<bool>,
    /// 移到另一个分组
    #[arg(long)]
    pub move_to: Option<String>,
}

/// `pw gen`
#[derive(Debug, Args)]
pub struct GenArgs {
    /// 长度
    #[arg(long, short, default_value_t = 20)]
    pub length: usize,
    /// 不要符号
    #[arg(long)]
    pub no_symbols: bool,
    /// 不要数字
    #[arg(long)]
    pub no_digits: bool,
    /// 不要大写字母
    #[arg(long)]
    pub no_uppercase: bool,
    /// 不要小写字母
    #[arg(long)]
    pub no_lowercase: bool,
    /// 排除易混字符（0 O 1 l I）
    #[arg(long)]
    pub avoid_ambiguous: bool,
    /// 复制到剪贴板，30 秒后清除
    #[arg(long)]
    pub copy: bool,
}

/// `pw device …`
#[derive(Debug, Subcommand)]
pub enum DeviceCmd {
    /// 设备和待批准的加入请求
    Ls,
    /// 批准新设备
    Approve {
        /// 新设备上显示的 6 位配对码
        pairing_code: String,
        /// 加入请求编号（待批准的不止一个时）
        #[arg(long)]
        enrollment: Option<String>,
    },
    /// 作废设备
    Revoke {
        /// 设备编号
        device_id: String,
    },
}

/// `pw template …`
#[derive(Debug, Subcommand)]
pub enum TemplateCmd {
    /// 列出模板
    Ls,
    /// 用编辑器打开 templates.toml
    Edit,
}

/// `pw group …`
#[derive(Debug, Subcommand)]
pub enum GroupCmd {
    /// 列出分组
    Ls,
    /// 新建分组
    Add {
        /// 名称
        name: String,
        /// 图标
        #[arg(long, default_value = "")]
        icon: String,
        /// 新条目默认敏感度
        #[arg(long, value_enum, default_value = "normal")]
        sensitivity: SensitivityArg,
    },
    /// 修改分组
    Edit {
        /// 分组（名称或编号）
        group: String,
        /// 新名称
        #[arg(long)]
        name: Option<String>,
        /// 新图标
        #[arg(long)]
        icon: Option<String>,
        /// 新默认敏感度
        #[arg(long, value_enum)]
        sensitivity: Option<SensitivityArg>,
    },
}

/// `pw attach …`
#[derive(Debug, Subcommand)]
pub enum AttachCmd {
    /// 给条目加附件（不超过 100 MB）
    Add {
        /// 条目
        item: String,
        /// 文件
        file: PathBuf,
        /// 显示名（默认文件名）
        #[arg(long)]
        name: Option<String>,
    },
    /// 把附件解密保存到文件
    Save {
        /// 条目
        item: String,
        /// 附件名或附件编号
        attachment: String,
        /// 保存到
        #[arg(long)]
        out: PathBuf,
    },
}

/// `pw server …`
#[derive(Subcommand)]
pub enum ServerCmd {
    /// 本地 → 同步：把本地全部数据上传到一个空服务端
    Connect {
        /// 服务端地址
        url: String,
        /// 一次性初始化码（不填会提示输入）
        #[arg(long)]
        setup_code: Option<String>,
        /// 本设备名
        #[arg(long)]
        device_name: Option<String>,
    },
    /// 同步 → 本地：保留本机数据，作废本设备令牌
    Disconnect {
        /// 不再确认
        #[arg(long, short)]
        yes: bool,
    },
}

/// `pw backup …`
#[derive(Debug, Subcommand)]
pub enum BackupCmd {
    /// 立即备份
    Now,
    /// 列出备份
    Ls,
    /// 查看 / 修改备份设置（不带参数 = 查看）
    Config {
        /// 备份目录
        #[arg(long)]
        dir: Option<PathBuf>,
        /// 保留份数
        #[arg(long)]
        keep: Option<u32>,
        /// 开启自动备份
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        /// 关闭自动备份
        #[arg(long)]
        disable: bool,
    },
    /// 从备份文件恢复到一个空的本地库
    Restore {
        /// 备份文件
        file: PathBuf,
        /// 主密码输入方式
        #[command(flatten)]
        pw: PasswordInput,
    },
}

/// 共享成员权限。
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Permission {
    /// 只读
    Read,
    /// 允许编辑条目
    Edit,
}
impl From<Permission> for pw_core::share::Role {
    fn from(p: Permission) -> Self {
        match p {
            Permission::Read => Self::Read,
            Permission::Edit => Self::Edit,
        }
    }
}
/// 本机换钥匙批次操作。
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum BatchAction {
    /// 放弃本机暂存，继续冻结
    Abort,
    /// 从冻结点重试
    Retry,
}
/// 分组共享。邀请链接和核对码只从交互终端输入。
#[derive(Debug, Subcommand)]
pub enum ShareCmd {
    /// 创建邀请，链接只显示一次
    Invite {
        /// 分组名称或编号
        group: String,
        /// 主人昵称
        #[arg(long)]
        name: Option<String>,
        /// 成员权限
        #[arg(long, value_enum, default_value = "read")]
        role: Permission,
    },
    /// 撤回未领取的邀请
    InviteCancel {
        /// 邀请编号
        inv: String,
    },
    /// 查看邀请、待批准申请、成员和换钥匙进度
    Ls,
    /// 输入对方报来的六位核对码后批准
    Approve {
        /// 成员编号
        member: String,
    },
    /// 拒绝申请
    Reject {
        /// 成员编号
        member: String,
    },
    /// 变更权限
    Role {
        /// 成员编号
        member: String,
        /// 新权限
        #[arg(value_enum)]
        role: Permission,
    },
    /// 移除成员并开始换钥匙
    Remove {
        /// 成员编号
        member: String,
    },
    /// 管理本机换钥匙批次
    Rotation {
        /// 分组名称或编号
        group: String,
        /// 中止或重试
        #[arg(value_enum)]
        action: BatchAction,
    },
    /// 隐藏输入邀请链接，预览后申请
    Join {
        /// 成员昵称
        #[arg(long)]
        name: Option<String>,
    },
    /// 恢复待办并显示加入进度
    Joins,
    /// 查看一个申请，省略编号则查看已加入的连接
    Status {
        /// 本机申请编号
        join_id: Option<String>,
    },
    /// 取消申请
    Cancel {
        /// 本机申请编号
        join_id: String,
    },
    /// 退出共享并清除本机缓存
    Leave {
        /// 连接编号
        link_id: String,
        /// 仅本机强制退出，丢弃待发修改，主人端令牌仍可能有效
        #[arg(long)]
        force_local: bool,
    },
}

/// `pw installer` 的步骤（只给 Windows 安装程序用）。
#[cfg(windows)]
#[derive(Debug, Subcommand)]
pub enum InstallerAction {
    /// 装好新文件后：核对版本、换掉旧代理、登记自启/原生主机/PATH、启动代理
    Finish {
        /// 安装包的版本号，和本程序不一致就报错
        #[arg(long)]
        expect_version: String,
    },
    /// 卸载前：停代理、撤销登记
    Remove,
}
