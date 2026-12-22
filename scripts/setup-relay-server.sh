#!/usr/bin/env bash
set -euo pipefail

# PrismDock 内网中转服务器初始化脚本
# 功能：新建受限系统账号 `prism-relay`，仅允许建立反向 Unix 套接字通道（无 shell、无 TCP 转发、无本地 socket 访问）
# 用法：sudo bash scripts/setup-relay-server.sh [中转公钥文件路径]

RELAY_USER="prism-relay"
RELAY_HOME="/home/${RELAY_USER}"
SOCK_DIR="${RELAY_HOME}/c"
SSHD_CFG="/etc/ssh/sshd_config"
PUBKEY_FILE="${1:-}"

if [ "$(id -u)" -ne 0 ]; then
  echo "请使用 root 或 sudo 运行此脚本" >&2
  exit 1
fi

NOLOGIN_BIN="$(command -v nologin || echo /sbin/nologin)"

# 1. 创建受限账号（禁止交互式 shell 登录）
if ! id -u "${RELAY_USER}" >/dev/null 2>&1; then
  useradd -m -d "${RELAY_HOME}" -s "${NOLOGIN_BIN}" "${RELAY_USER}"
fi

# 2. 设置严格目录权限：仅 /home/prism-relay/c 可存放客户反向套接字
mkdir -p "${RELAY_HOME}/.ssh" "${SOCK_DIR}"
chown "${RELAY_USER}:${RELAY_USER}" "${RELAY_HOME}" "${RELAY_HOME}/.ssh" "${SOCK_DIR}"
chmod 750 "${RELAY_HOME}"
chmod 700 "${RELAY_HOME}/.ssh"
chmod 750 "${SOCK_DIR}"
touch "${RELAY_HOME}/.ssh/authorized_keys"
chown "${RELAY_USER}:${RELAY_USER}" "${RELAY_HOME}/.ssh/authorized_keys"
chmod 600 "${RELAY_HOME}/.ssh/authorized_keys"

# 3. 若传入中转公钥，幂等写入 authorized_keys（禁用 PTY/Agent/X11，注意不可加 no-port-forwarding 否则会同时禁用 streamlocal）
if [ -n "${PUBKEY_FILE}" ] && [ -f "${PUBKEY_FILE}" ]; then
  PUBKEY_CONTENT="$(tr -d '\r\n' < "${PUBKEY_FILE}")"
  LINE="no-pty,no-agent-forwarding,no-X11-forwarding ${PUBKEY_CONTENT}"
  grep -qxF "${LINE}" "${RELAY_HOME}/.ssh/authorized_keys" 2>/dev/null \
    || printf '%s\n' "${LINE}" >> "${RELAY_HOME}/.ssh/authorized_keys"
fi

# 4. 备份 sshd_config，幂等写入/更新受限 Match User 块
BACKUP="${SSHD_CFG}.bak.prismdock.$(date +%Y%m%d_%H%M%S)"
cp -a "${SSHD_CFG}" "${BACKUP}"

if grep -q '^# BEGIN PRISMDOCK-RELAY$' "${SSHD_CFG}"; then
  awk '/^# BEGIN PRISMDOCK-RELAY$/{skip=1;next} /^# END PRISMDOCK-RELAY$/{skip=0;next} !skip' "${SSHD_CFG}" > "${SSHD_CFG}.tmp.prismdock"
  mv "${SSHD_CFG}.tmp.prismdock" "${SSHD_CFG}"
fi

# 说明：OpenSSH 8.0 在校验 streamlocal-forward@openssh.com 时会连带检查 AllowTcpForwarding 的 remote 位；
# 因此这里设置 AllowTcpForwarding remote，并配合 PermitOpen none + PermitListen none 彻底禁用所有 TCP 转发，
# 同时用 AllowStreamLocalForwarding remote 仅允许反向 Unix 套接字监听（禁止客户访问中转机本地任何 Unix 套接字）。
cat >> "${SSHD_CFG}" <<EOF

# BEGIN PRISMDOCK-RELAY
Match User ${RELAY_USER}
    AllowTcpForwarding remote
    PermitOpen none
    PermitListen none
    AllowStreamLocalForwarding remote
    StreamLocalBindUnlink yes
    StreamLocalBindMask 0117
    AllowAgentForwarding no
    X11Forwarding no
    PermitTTY no
    ClientAliveInterval 20
    ClientAliveCountMax 3
    ForceCommand ${NOLOGIN_BIN}
# END PRISMDOCK-RELAY
EOF

# 5. 先用 sshd -t 校验语法，失败则自动回滚备份
if ! sshd -t; then
  echo "sshd -t 语法校验失败，已自动回滚到 ${BACKUP}" >&2
  cp -a "${BACKUP}" "${SSHD_CFG}"
  exit 1
fi

systemctl reload sshd 2>/dev/null || systemctl reload ssh 2>/dev/null
echo "PRISMDOCK_RELAY_SETUP_OK (backup: ${BACKUP})"
