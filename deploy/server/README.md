# 在 Ubuntu / Debian 部署 pw-server

## 构建

在仓库根目录执行。交叉编译需要 Rust stable、Zig 和 cargo-zigbuild。SQLite 随程序编译，无需在目标机安装开发包。

```sh
rustup target add x86_64-unknown-linux-gnu
cargo zigbuild --locked --release -p pw-server --target x86_64-unknown-linux-gnu
# 产物在 target/x86_64-unknown-linux-gnu/release/pw-server
```

也可以在目标架构的 Linux 上用 Rust stable 和 C 编译器执行
`cargo build --locked --release -p pw-server`，产物在 `target/release/pw-server`。

## 安装

1. 确认域名指向这台机器。检查 `command -v caddy`、`sudo ss -ltnp` 和现有站点，确保 80、443 可交给 Caddy，8787 未被占用。已有其他网关时先协调端口。防火墙只需对外开放站点的 80、443。
2. 将本目录和构建出的二进制传到目标机。在本目录执行以下命令。脚本会创建专用用户、安装二进制和 systemd 单元、启用并重启服务。重复执行会保留库文件，脚本不修改 Caddy 配置。

```sh
sudo sh ./install.sh /path/to/pw-server
sudo systemctl status pw-server
curl -fsS http://127.0.0.1:8787/v1/health
```

单元文件里的沙箱项在较老的 systemd 上会被忽略（只告警、不报错）。装好后可运行 `systemd-analyze security pw-server` 查看实际生效情况。

3. 如尚未安装 Caddy，请按 [Caddy 官方安装说明](https://caddyserver.com/docs/install#debian-ubuntu-raspbian) 安装。确认无重复站点和现有通配导入，且目标文件未被占用。单独放置本站片段，例如 `sudo install -m 0644 ./Caddyfile /etc/caddy/pw-server.caddy`。在现有主配置顶层加入一次 `import /etc/caddy/pw-server.caddy`，保留其他站点。片段[限制请求体](https://caddyserver.com/docs/caddyfile/directives/request_body)为 110 MB，由 Caddy 终止 TLS 并[反代到本机](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy)。轮询凭据和令牌都放在请求头里，不要让代理、追踪或访问日志记录认证头和 `X-Poll-Secret`。

```sh
sudo caddy validate --config /etc/caddy/Caddyfile
# 校验成功后
sudo systemctl reload caddy
curl -fsS https://vault.example.com/v1/health
```

4. 首次使用时在私密终端运行 `sudo -u pwvault /usr/local/bin/pw-server init`，在 15 分钟内用客户端 `pw init --server https://vault.example.com` 输入一次性码。初始化前重新生成会使前一个码失效。请勿把码写入日志。

## 管理与升级

所有管理命令都以 `pwvault` 身份运行，操作与服务相同的库。以下示例的尖括号部分需替换。所有设备丢失时，在新设备发起加入后 10 分钟内核对配对码，再用服务器批准。

```text
sudo -u pwvault /usr/local/bin/pw-server device ls
sudo -u pwvault /usr/local/bin/pw-server device approve <六位配对码>
sudo -u pwvault /usr/local/bin/pw-server device revoke <设备 UUID>
sudo -u pwvault /usr/local/bin/pw-server stats
```

默认数据目录为 `/var/lib/1e9pw`（0700），含 `vault.db`、WAL 相关文件和 `blobs/`。手动运行时支持 `--data-dir` / `PW_SERVER_DATA_DIR` 、`--listen` / `PW_SERVER_LISTEN` 和 `--blob-quota-gib` / `PW_SERVER_BLOB_QUOTA_GIB`（附件总量上限，默认 20），命令行优先，默认监听 `127.0.0.1:8787`。仅信任来自此 IPv4 地址的反代头。若修改单元中的路径，需同步调整工作目录、写入白名单及管理命令。确保同机其他进程可信。

**先升级服务端，再升级客户端。** 服务端不发布预编译包。按上文从可信源码构建新版，传到服务器，等客户端同步完成并暂停管理命令。确认新版的数据格式与旧版兼容。需要数据备份时，在停机状态下将整个数据目录保存到受保护的位置。

在新版 `deploy/server` 目录执行以下命令，传入有执行权限的新版二进制路径。

```sh
sudo sh ./upgrade.sh /path/to/new/pw-server
```

脚本先运行新版的 `--version`，将旧程序备份为 `/usr/local/bin/pw-server.bak-<UTC时间>`，再停服务、替换程序并启动。启动后最多等 60 秒，直到 `http://127.0.0.1:8787/v1/health` 返回 HTTP 200。替换、启动或健康检查失败时，脚本会恢复旧程序、重启服务并以非零状态退出。脚本只回退二进制，不修改或还原数据库。失败时用 `sudo journalctl -u pw-server` 排查，并确认服务已恢复。成功后检查 `stats` 和客户端同步，无需重新初始化。
