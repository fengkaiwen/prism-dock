import React, { useEffect, useState } from "react";
import {
  BookOpen,
  CheckCircle2,
  FolderOpen,
  KeyRound,
  Loader2,
  Lock,
  Server,
  X,
} from "lucide-react";
import { useAppStore } from "../stores/appStore";
import { api } from "../lib/ipc";
import type { CloudGuideSection, FriendlySshError } from "../types/prism";

export const AddServerModal: React.FC = () => {
  const activeModal = useAppStore((s) => s.activeModal);
  const closeModal = useAppStore((s) => s.closeModal);
  const vendorState = useAppStore((s) => s.vendorState);
  const provisionProgress = useAppStore((s) => s.provisionProgress);
  const provisionResult = useAppStore((s) => s.provisionResult);
  const clearProvisionState = useAppStore((s) => s.clearProvisionState);

  const prefill = activeModal?.kind === "addServer" ? activeModal.prefill : undefined;

  const [alias, setAlias] = useState(prefill?.alias ?? "");
  const [hostname, setHostname] = useState(prefill?.host ?? "");
  const [port, setPort] = useState(String(prefill?.port ?? 22));
  const [user, setUser] = useState(prefill?.user ?? "root");
  const [note, setNote] = useState(prefill?.note ?? "");
  const [authTab, setAuthTab] = useState<"password" | "pem">("password");
  const [password, setPassword] = useState("");
  const [pemPath, setPemPath] = useState("");
  const [pemPassphrase, setPemPassphrase] = useState("");
  const [installVendorKey, setInstallVendorKey] = useState(
    Boolean(vendorState.customer_binding?.assist_enabled_default)
  );
  const [replaceExisting, setReplaceExisting] = useState(Boolean(prefill?.replaceExisting));
  const [keyPreview, setKeyPreview] = useState("~/.ssh/id_ed25519_<alias>");
  const [showGuide, setShowGuide] = useState(false);
  const [guides, setGuides] = useState<CloudGuideSection[]>([]);
  const [guideIdx, setGuideIdx] = useState(0);
  const [friendlyErr, setFriendlyErr] = useState<FriendlySshError | null>(null);
  const [localError, setLocalError] = useState<string | null>(null);

  useEffect(() => {
    api.getCloudGuide().then(setGuides).catch(() => {});
  }, []);

  useEffect(() => {
    const targetAlias = alias.trim() || hostname.trim().replace(/[^a-zA-Z0-9_-]/g, "-");
    api.previewKeyPath(targetAlias).then(setKeyPreview).catch(() => {});
  }, [alias, hostname]);

  useEffect(() => {
    if (provisionResult && "Err" in provisionResult) {
      api
        .translateProvisionErr(provisionResult.Err)
        .then(setFriendlyErr)
        .catch(() => {});
    } else {
      setFriendlyErr(null);
    }
  }, [provisionResult]);

  if (activeModal?.kind !== "addServer") return null;

  const running = provisionProgress !== null;
  const succeeded = provisionResult && "Ok" in provisionResult;
  const vendorProfile =
    vendorState.mode === "Customer"
      ? vendorState.customer_binding?.profile
      : vendorState.operator?.profile;

  const handleSmartHostChange = async (val: string) => {
    setHostname(val);
    if (val.includes("@") || val.trim().startsWith("ssh ") || val.includes(":")) {
      const parsed = await api.parseSshInput(val).catch(() => null);
      if (parsed) {
        setHostname(parsed.hostname);
        if (parsed.port) setPort(String(parsed.port));
        if (parsed.user) setUser(parsed.user);
        if (!alias.trim()) {
          setAlias(parsed.hostname.replace(/[^a-zA-Z0-9_-]/g, "-"));
        }
      }
    }
  };

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    setLocalError(null);
    const cleanHost = hostname.trim();
    const cleanAlias = alias.trim() || cleanHost.replace(/[^a-zA-Z0-9_-]/g, "-");
    const cleanPort = parseInt(port.trim(), 10) || 22;
    const cleanUser = user.trim() || "root";

    if (!cleanHost) {
      setLocalError("请输入服务器 IP 或域名");
      return;
    }
    if (authTab === "password" && !password) {
      setLocalError("请输入一次性登录密码（密码仅在内存使用，绝不落盘）");
      return;
    }
    if (authTab === "pem" && !pemPath.trim()) {
      setLocalError("请选择或填写本地 .pem 私钥文件路径");
      return;
    }

    clearProvisionState();
    const vendorKeyPair: [string, string] | null =
      installVendorKey && vendorProfile?.support_public_key.trim()
        ? [
            vendorProfile.support_public_key.trim(),
            `prismdock-vendor:${vendorProfile.vendor_id}`,
          ]
        : null;

    api
      .sendBackend({
        type: "ProvisionNewServer",
        data: {
          alias: cleanAlias,
          hostname: cleanHost,
          port: cleanPort,
          user: cleanUser,
          auth:
            authTab === "password"
              ? { type: "Password", data: password }
              : {
                  type: "PrivateKeyFile",
                  data: { path: pemPath.trim(), passphrase: pemPassphrase },
                },
          comment_note: note.trim(),
          install_vendor_key: vendorKeyPair,
          replace_existing: replaceExisting,
        },
      })
      .catch((err) => setLocalError(String(err)));
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-[var(--scrim)] backdrop-blur-xs">
      <div className="glass-modal w-full max-w-xl max-h-[88vh] flex flex-col overflow-hidden">
        <div className="px-4 py-3 border-b border-[var(--border)] flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Server className="w-4 h-4 text-[var(--primary)]" />
            <span className="font-semibold text-[14px]">
              {replaceExisting ? "重新配对服务器密钥" : "添加新服务器（自动免密配对）"}
            </span>
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => setShowGuide(!showGuide)}
              className="btn-ghost px-2.5 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer text-[var(--primary)]"
            >
              <BookOpen className="w-3.5 h-3.5" />
              <span>{showGuide ? "隐藏云厂商引导" : "不会填？看云厂商引导"}</span>
            </button>
            <button type="button" onClick={closeModal} className="btn-ghost p-1 cursor-pointer">
              <X className="w-4 h-4" />
            </button>
          </div>
        </div>

        <form onSubmit={handleSubmit} className="flex-1 overflow-y-auto p-4 space-y-3.5 text-[12.5px]">
          {/* Cloud onboarding guide */}
          {showGuide && guides.length > 0 && (
            <div className="glass-subtle p-3 space-y-2">
              <div className="flex flex-wrap gap-1">
                {guides.map((g, i) => (
                  <button
                    key={g.tab}
                    type="button"
                    onClick={() => setGuideIdx(i)}
                    className={`px-2 py-0.5 text-[11.5px] rounded-md cursor-pointer ${
                      guideIdx === i ? "bg-[var(--primary)] text-white font-medium" : "btn-ghost"
                    }`}
                  >
                    {g.label}
                  </button>
                ))}
              </div>
              <ul className="space-y-1 text-[11.5px] text-[var(--fg-secondary)] leading-relaxed selectable">
                {guides[guideIdx]?.lines.map((line, i) => (
                  <li key={i}>{line}</li>
                ))}
              </ul>
            </div>
          )}

          <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5">
            <div className="sm:col-span-2 space-y-1">
              <label className="text-[11.5px] text-[var(--fg-secondary)]">
                服务器 IP / 域名（支持直接粘贴 <code className="font-mono-code">ssh -p 22 root@ip</code>）
              </label>
              <input
                type="text"
                value={hostname}
                onChange={(e) => handleSmartHostChange(e.target.value)}
                placeholder="例如 47.100.x.x 或粘贴整行 ssh 命令"
                className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11.5px] text-[var(--fg-secondary)]">SSH 端口</label>
              <input
                type="number"
                min={1}
                max={65535}
                value={port}
                onChange={(e) => setPort(e.target.value)}
                className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
              />
            </div>
          </div>

          <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5">
            <div className="space-y-1">
              <label className="text-[11.5px] text-[var(--fg-secondary)]">登录用户名</label>
              <input
                type="text"
                value={user}
                onChange={(e) => setUser(e.target.value)}
                placeholder="root / ubuntu"
                className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11.5px] text-[var(--fg-secondary)]">节点别名 (Host)</label>
              <input
                type="text"
                value={alias}
                onChange={(e) => setAlias(e.target.value)}
                placeholder="如 prod-web-01"
                className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
              />
            </div>
            <div className="space-y-1">
              <label className="text-[11.5px] text-[var(--fg-secondary)]">备注说明 (可选)</label>
              <input
                type="text"
                value={note}
                onChange={(e) => setNote(e.target.value)}
                placeholder="如 华东生产机"
                className="glass-input w-full px-2.5 py-1.5 text-[12px]"
              />
            </div>
          </div>

          {/* Auth mode switcher */}
          <div className="space-y-2 pt-1">
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() => setAuthTab("password")}
                className={`flex-1 py-1.5 px-3 rounded-lg text-[12px] flex items-center justify-center gap-1.5 cursor-pointer ${
                  authTab === "password" ? "bg-[var(--primary)] text-white font-medium" : "btn-ghost"
                }`}
              >
                <Lock className="w-3.5 h-3.5" />
                <span>一次性密码配对</span>
              </button>
              <button
                type="button"
                onClick={() => setAuthTab("pem")}
                className={`flex-1 py-1.5 px-3 rounded-lg text-[12px] flex items-center justify-center gap-1.5 cursor-pointer ${
                  authTab === "pem" ? "bg-[var(--primary)] text-white font-medium" : "btn-ghost"
                }`}
              >
                <KeyRound className="w-3.5 h-3.5" />
                <span>已有密钥文件 (.pem)</span>
              </button>
            </div>

            {authTab === "password" ? (
              <div className="space-y-1">
                <label className="text-[11.5px] text-[var(--fg-secondary)]">
                  一次性 SSH 登录密码（仅用于部署新 Ed25519 公钥，用完内存清零不落盘）
                </label>
                <input
                  type="password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  placeholder="输入服务器密码"
                  className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
                />
              </div>
            ) : (
              <div className="space-y-2">
                <div className="space-y-1">
                  <label className="text-[11.5px] text-[var(--fg-secondary)]">
                    本地私钥文件路径 (.pem / id_ed25519 / id_rsa)
                  </label>
                  <div className="flex gap-2">
                    <input
                      type="text"
                      value={pemPath}
                      onChange={(e) => setPemPath(e.target.value)}
                      placeholder="例如 C:\Users\...\server.pem"
                      className="glass-input flex-1 px-2.5 py-1.5 font-mono-code text-[12px]"
                    />
                    <button
                      type="button"
                      onClick={async () => {
                        const p = await api.pickKeyFile();
                        if (p) setPemPath(p);
                      }}
                      className="btn-ghost px-2.5 py-1.5 text-[12px] flex items-center gap-1 cursor-pointer shrink-0"
                    >
                      <FolderOpen className="w-3.5 h-3.5" />
                      <span>浏览</span>
                    </button>
                  </div>
                </div>
                <div className="space-y-1">
                  <label className="text-[11.5px] text-[var(--fg-secondary)]">
                    密钥口令 Passphrase（若无加密留空）
                  </label>
                  <input
                    type="password"
                    value={pemPassphrase}
                    onChange={(e) => setPemPassphrase(e.target.value)}
                    placeholder="可选"
                    className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
                  />
                </div>
              </div>
            )}
          </div>

          <div className="text-[11px] text-[var(--fg-muted)] font-mono-code bg-[rgba(var(--sec-rgb),0.3)] px-2.5 py-1.5 rounded-lg">
            自动生成的专属免密私钥：{keyPreview}
          </div>

          <div className="space-y-1.5">
            {vendorProfile?.support_public_key.trim() && (
              <label className="flex items-center gap-2 text-[12px] cursor-pointer">
                <input
                  type="checkbox"
                  checked={installVendorKey}
                  onChange={(e) => setInstallVendorKey(e.target.checked)}
                />
                <span>
                  同时安装服务商「{vendorProfile.vendor_name}」远程协助公钥（随时可一键撤销）
                </span>
              </label>
            )}
            <label className="flex items-center gap-2 text-[12px] cursor-pointer">
              <input
                type="checkbox"
                checked={replaceExisting}
                onChange={(e) => setReplaceExisting(e.target.checked)}
              />
              <span>若该别名已存在于 ~/.ssh/config，验证成功后自动替换旧配置</span>
            </label>
          </div>

          {/* Progress */}
          {running && provisionProgress && (
            <div className="glass-subtle p-3 flex items-center gap-2.5 text-[12px]">
              <Loader2 className="w-4 h-4 animate-spin text-[var(--primary)] shrink-0" />
              <div>
                <div className="font-medium">步骤 {provisionProgress.step} / 5</div>
                <div className="text-[var(--fg-muted)]">{provisionProgress.detail}</div>
              </div>
            </div>
          )}

          {/* Success */}
          {succeeded && provisionResult && "Ok" in provisionResult && (
            <div className="rounded-xl p-3 bg-[color-mix(in_srgb,var(--success)_12%,transparent)] border border-[color-mix(in_srgb,var(--success)_35%,transparent)] flex items-center gap-2 text-[12.5px]">
              <CheckCircle2 className="w-4 h-4 text-[var(--success)] shrink-0" />
              <span>{provisionResult.Ok}</span>
            </div>
          )}

          {/* Local validation or friendly translated error */}
          {localError && (
            <div className="text-[12px] text-[var(--destructive)] bg-[color-mix(in_srgb,var(--destructive)_10%,transparent)] px-3 py-2 rounded-lg">
              {localError}
            </div>
          )}

          {friendlyErr && (
            <div className="rounded-xl p-3 bg-[color-mix(in_srgb,var(--destructive)_9%,transparent)] border border-[color-mix(in_srgb,var(--destructive)_35%,transparent)] space-y-1.5 text-[12px]">
              <div className="font-semibold text-[var(--destructive)]">{friendlyErr.title}</div>
              <p className="text-[var(--fg-secondary)]">{friendlyErr.cause}</p>
              <ul className="list-disc pl-5 text-[11.5px] space-y-0.5">
                {friendlyErr.next_steps.map((s, i) => (
                  <li key={i}>{s}</li>
                ))}
              </ul>
              <div className="flex items-center gap-2 pt-1">
                {friendlyErr.action === "SwitchToPemKey" && (
                  <button
                    type="button"
                    onClick={() => setAuthTab("pem")}
                    className="btn-primary px-2.5 py-1 text-[11.5px] cursor-pointer"
                  >
                    切换到 .pem 密钥模式
                  </button>
                )}
                {friendlyErr.action === "OpenCloudGuide" && (
                  <button
                    type="button"
                    onClick={() => setShowGuide(true)}
                    className="btn-primary px-2.5 py-1 text-[11.5px] cursor-pointer"
                  >
                    打开云厂商安全组排查引导
                  </button>
                )}
              </div>
            </div>
          )}

          <div className="flex items-center justify-end gap-2 pt-2 border-t border-[var(--border)]">
            <button type="button" onClick={closeModal} className="btn-ghost px-3.5 py-1.5 text-[12.5px] cursor-pointer">
              {succeeded ? "完成" : "取消"}
            </button>
            {!succeeded && (
              <button
                type="submit"
                disabled={running}
                className="btn-primary px-4 py-1.5 text-[12.5px] cursor-pointer"
              >
                {running ? "正在配对..." : "一键生成密钥并接入"}
              </button>
            )}
          </div>
        </form>
      </div>
    </div>
  );
};
