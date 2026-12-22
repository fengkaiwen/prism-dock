import React, { useEffect, useState } from "react";
import {
  Building2,
  Copy,
  KeyRound,
  Link2,
  Loader2,
  Plus,
  RefreshCw,
  ShieldCheck,
  Trash2,
  Users,
  Wifi,
  X,
} from "lucide-react";
import { useAppStore } from "../stores/appStore";
import { api, copyText } from "../lib/ipc";
import type {
  BindingPayload,
  CustomerAccessMode,
  CustomerRecord,
  OperatorProfile,
} from "../types/prism";

export const VendorCenterModal: React.FC = () => {
  const activeModal = useAppStore((s) => s.activeModal);
  const closeModal = useAppStore((s) => s.closeModal);
  const vendorState = useAppStore((s) => s.vendorState);
  const uiPrefs = useAppStore((s) => s.uiPrefs);
  const updateUiPrefs = useAppStore((s) => s.updateUiPrefs);
  const onlineRelay = useAppStore((s) => s.onlineRelayCustomers);
  const relayLoading = useAppStore((s) => s.relayCustomersLoading);
  const setRelayLoading = useAppStore((s) => s.setRelayCustomersLoading);
  const pushToast = useAppStore((s) => s.pushToast);

  const [tab, setTab] = useState<"customer" | "operator" | "customers">("customer");
  const [bindingInput, setBindingInput] = useState("");
  const [decoded, setDecoded] = useState<BindingPayload | null>(null);
  const [decodeErr, setDecodeErr] = useState<string | null>(null);

  // Operator draft
  const [vendorId, setVendorId] = useState("");
  const [vendorName, setVendorName] = useState("");
  const [contact, setContact] = useState("");
  const [supportPubkey, setSupportPubkey] = useState("");
  const [supportPrivPath, setSupportPrivPath] = useState("");
  const [relayHost, setRelayHost] = useState("");
  const [relayPort, setRelayPort] = useState("22");
  const [relayUser, setRelayUser] = useState("prism-relay");
  const [relayPrivPem, setRelayPrivPem] = useState<string | null>(null);
  const [relayPubPreview, setRelayPubPreview] = useState("");
  const [helpWecom, setHelpWecom] = useState("");
  const [helpDingUrl, setHelpDingUrl] = useState("");
  const [helpDingSecret, setHelpDingSecret] = useState("");
  const [helpFeishuUrl, setHelpFeishuUrl] = useState("");
  const [helpFeishuSecret, setHelpFeishuSecret] = useState("");
  const [lowFreq, setLowFreq] = useState(true);

  // Customer directory draft
  const [custId, setCustId] = useState("");
  const [custName, setCustName] = useState("");
  const [custContact, setCustContact] = useState("");
  const [custAccess, setCustAccess] = useState<CustomerAccessMode>("Direct");
  const [custNotes, setCustNotes] = useState("");
  const [relayRemoteUser, setRelayRemoteUser] = useState("root");
  const [generatedCode, setGeneratedCode] = useState<{ name: string; code: string } | null>(null);

  useEffect(() => {
    if (activeModal?.kind !== "vendorCenter") return;
    setTab(
      activeModal.initialTab ??
        (vendorState.mode === "Operator" ? "customers" : "customer")
    );
    const op = vendorState.operator;
    setVendorId(op?.profile.vendor_id ?? "");
    setVendorName(op?.profile.vendor_name ?? "");
    setContact(op?.profile.contact_info ?? "");
    setSupportPubkey(op?.profile.support_public_key ?? "");
    setSupportPrivPath(op?.support_private_key_path ?? "");
    setRelayHost(op?.profile.relay_host ?? "");
    setRelayPort(String(op?.profile.relay_port ?? 22));
    setRelayUser(op?.profile.relay_user || "prism-relay");
    setRelayPrivPem(op?.profile.relay_private_key_pem ?? null);
    setHelpWecom(op?.profile.help_wecom_webhook ?? "");
    setHelpDingUrl(op?.profile.help_dingtalk_webhook ?? "");
    setHelpDingSecret(op?.profile.help_dingtalk_secret ?? "");
    setHelpFeishuUrl(op?.profile.help_feishu_webhook ?? "");
    setHelpFeishuSecret(op?.profile.help_feishu_secret ?? "");
    setLowFreq(op?.low_freq_polling_enabled ?? true);
    api.readRelayPubkeyPreview().then(setRelayPubPreview).catch(() => {});
  }, [activeModal, vendorState]);

  if (activeModal?.kind !== "vendorCenter") return null;

  const handleDecodeInput = async (val: string) => {
    setBindingInput(val);
    if (!val.trim()) {
      setDecoded(null);
      setDecodeErr(null);
      return;
    }
    try {
      const payload = await api.decodeBindingCode(val);
      setDecoded(payload);
      setDecodeErr(null);
    } catch (e) {
      setDecoded(null);
      setDecodeErr(String(e));
    }
  };

  const saveOperator = () => {
    const profile: OperatorProfile = {
      profile: {
        vendor_id: vendorId.trim(),
        vendor_name: vendorName.trim(),
        contact_info: contact.trim(),
        support_public_key: supportPubkey.trim(),
        relay_host: relayHost.trim(),
        relay_port: parseInt(relayPort, 10) || 22,
        relay_user: relayUser.trim() || "prism-relay",
        relay_private_key_pem: relayPrivPem,
        help_wecom_webhook: helpWecom.trim(),
        help_dingtalk_webhook: helpDingUrl.trim(),
        help_dingtalk_secret: helpDingSecret.trim(),
        help_feishu_webhook: helpFeishuUrl.trim(),
        help_feishu_secret: helpFeishuSecret.trim(),
      },
      support_private_key_path: supportPrivPath.trim(),
      low_freq_polling_enabled: lowFreq,
    };
    api.sendBackend({ type: "SaveOperatorProfile", data: profile }).catch(() => {});
    pushToast("服务商运维方配置已保存，已切换至运维模式");
  };

  const addCustomerRecord = () => {
    if (!custId.trim() || !custName.trim()) {
      pushToast("请填写客户 ID 和客户名称", true);
      return;
    }
    const existing = vendorState.customers.customers.filter(
      (c) => c.customer_id !== custId.trim()
    );
    const rec: CustomerRecord = {
      customer_id: custId.trim(),
      customer_name: custName.trim(),
      contact: custContact.trim(),
      access_mode: custAccess,
      notes: custNotes.trim(),
      server_aliases: [],
    };
    api
      .sendBackend({
        type: "SaveCustomerRegistry",
        data: { customers: [...existing, rec] },
      })
      .catch(() => {});
    setCustId("");
    setCustName("");
    setCustContact("");
    setCustNotes("");
    pushToast(`客户「${rec.customer_name}」已保存`);
  };

  const deleteCustomerRecord = (id: string) => {
    const next = vendorState.customers.customers.filter((c) => c.customer_id !== id);
    api
      .sendBackend({ type: "SaveCustomerRegistry", data: { customers: next } })
      .catch(() => {});
  };

  const genCodeForCustomer = async (rec: CustomerRecord) => {
    const op = vendorState.operator;
    if (!op) {
      pushToast("请先在「运维方配置」中保存服务商资料", true);
      return;
    }
    try {
      const code = await api.encodeBindingCode({
        customer_id: rec.customer_id,
        customer_name: rec.customer_name,
        profile: op.profile,
      });
      setGeneratedCode({ name: rec.customer_name, code });
      await copyText(code);
      pushToast(`已为「${rec.customer_name}」生成并复制绑定码`);
    } catch (e) {
      pushToast(`生成绑定码失败: ${e}`, true);
    }
  };

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-[var(--scrim)] backdrop-blur-xs">
      <div className="glass-modal w-full max-w-2xl max-h-[88vh] flex flex-col overflow-hidden">
        <div className="px-4 py-3 border-b border-[var(--border)] flex items-center justify-between">
          <div className="flex items-center gap-2">
            <Building2 className="w-4 h-4 text-[var(--primary)]" />
            <span className="font-semibold text-[14px]">服务商中心 · 远程协助与内网穿透</span>
          </div>
          <button type="button" onClick={closeModal} className="btn-ghost p-1 cursor-pointer">
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Tabs */}
        <div className="px-4 pt-2.5 pb-2 border-b border-[var(--border)] flex items-center gap-1.5">
          {(
            [
              ["customer", "客户绑定服务商", Link2],
              ["operator", "运维方配置", ShieldCheck],
              ["customers", "客户名册与内网中继", Users],
            ] as const
          ).map(([id, label, Icon]) => (
            <button
              key={id}
              type="button"
              onClick={() => setTab(id)}
              className={`px-3 py-1.5 rounded-lg text-[12px] flex items-center gap-1.5 cursor-pointer ${
                tab === id ? "bg-[var(--primary)] text-white font-medium" : "btn-ghost"
              }`}
            >
              <Icon className="w-3.5 h-3.5" />
              <span>{label}</span>
            </button>
          ))}
        </div>

        <div className="flex-1 overflow-y-auto p-4 space-y-3.5 text-[12.5px]">
          {/* TAB 1: Customer Binding */}
          {tab === "customer" && (
            <div className="space-y-3">
              {vendorState.customer_binding ? (
                <div className="glass-subtle p-3.5 space-y-2">
                  <div className="flex items-center justify-between">
                    <span className="font-semibold text-[13px] text-[var(--success)]">
                      ✓ 已绑定服务商：{vendorState.customer_binding.profile.vendor_name}
                    </span>
                    {!vendorState.customer_binding.from_embedded && (
                      <button
                        type="button"
                        onClick={() => {
                          api.sendBackend({ type: "ClearCustomerBinding" }).catch(() => {});
                          pushToast("已解除服务商绑定");
                        }}
                        className="btn-danger px-2.5 py-1 text-[11.5px] cursor-pointer"
                      >
                        解除绑定
                      </button>
                    )}
                  </div>
                  <div className="text-[12px] text-[var(--fg-secondary)] space-y-0.5">
                    <div>
                      客户标识：{vendorState.customer_binding.customer_name} (
                      <code className="font-mono-code">
                        {vendorState.customer_binding.customer_id}
                      </code>
                      )
                    </div>
                    {vendorState.customer_binding.profile.contact_info && (
                      <div>联系方式：{vendorState.customer_binding.profile.contact_info}</div>
                    )}
                    {vendorState.customer_binding.profile.relay_host && (
                      <div>
                        内网中继主机：
                        <code className="font-mono-code">
                          {vendorState.customer_binding.profile.relay_host}:
                          {vendorState.customer_binding.profile.relay_port}
                        </code>
                      </div>
                    )}
                  </div>
                </div>
              ) : (
                <p className="text-[12px] text-[var(--fg-muted)]">
                  如果你是从技术服务商处获取的软件，把对方发给你的绑定码（以{" "}
                  <code className="font-mono-code">PRISM-BIND-V1:</code>{" "}
                  开头）粘贴到下方即可启用「一键求助」与「可随时撤销的远程协助」。
                </p>
              )}

              <div className="space-y-1.5">
                <label className="text-[11.5px] text-[var(--fg-secondary)]">
                  粘贴服务商绑定码 (PRISM-BIND-V1:...)
                </label>
                <textarea
                  rows={3}
                  value={bindingInput}
                  onChange={(e) => handleDecodeInput(e.target.value)}
                  placeholder="PRISM-BIND-V1:..."
                  className="glass-input w-full p-2.5 font-mono-code text-[11.5px]"
                />
              </div>

              {decodeErr && (
                <div className="text-[12px] text-[var(--destructive)]">{decodeErr}</div>
              )}

              {decoded && (
                <div className="rounded-xl p-3 bg-[color-mix(in_srgb,var(--success)_10%,transparent)] border border-[color-mix(in_srgb,var(--success)_35%,transparent)] space-y-2">
                  <div className="font-semibold text-[12.5px]">
                    绑定码校验通过：{decoded.profile.vendor_name} → 客户「{decoded.customer_name}」
                  </div>
                  <button
                    type="button"
                    onClick={() => {
                      api
                        .sendBackend({
                          type: "ApplyCustomerBinding",
                          data: {
                            customer_id: decoded.customer_id,
                            customer_name: decoded.customer_name,
                            profile: decoded.profile,
                            bound_at: new Date().toISOString(),
                            assist_enabled_default: true,
                            from_embedded: false,
                          },
                        })
                        .catch(() => {});
                      setBindingInput("");
                      setDecoded(null);
                      pushToast(`已成功绑定服务商「${decoded.profile.vendor_name}」`);
                    }}
                    className="btn-primary px-3.5 py-1.5 text-[12px] cursor-pointer"
                  >
                    确认应用此绑定
                  </button>
                </div>
              )}

              <div className="pt-2 border-t border-[var(--border)]">
                <label className="flex items-center gap-2 text-[12px] cursor-pointer">
                  <input
                    type="checkbox"
                    checked={uiPrefs.show_agent_in_customer_mode}
                    onChange={(e) =>
                      updateUiPrefs({ show_agent_in_customer_mode: e.target.checked })
                    }
                  />
                  <span>在已绑定的客户模式下也在顶栏显示「AI 运维助手」按钮</span>
                </label>
              </div>
            </div>
          )}

          {/* TAB 2: Operator Profile Setup */}
          {tab === "operator" && (
            <div className="space-y-3">
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5">
                <div className="space-y-1">
                  <label className="text-[11px] text-[var(--fg-muted)]">服务商 ID (字母/数字)</label>
                  <input
                    type="text"
                    value={vendorId}
                    onChange={(e) => setVendorId(e.target.value)}
                    placeholder="如 acme-ops"
                    className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[12px]"
                  />
                </div>
                <div className="space-y-1">
                  <label className="text-[11px] text-[var(--fg-muted)]">服务商名称</label>
                  <input
                    type="text"
                    value={vendorName}
                    onChange={(e) => setVendorName(e.target.value)}
                    placeholder="如 极光运维团队"
                    className="glass-input w-full px-2.5 py-1.5 text-[12px]"
                  />
                </div>
                <div className="space-y-1">
                  <label className="text-[11px] text-[var(--fg-muted)]">联系方式</label>
                  <input
                    type="text"
                    value={contact}
                    onChange={(e) => setContact(e.target.value)}
                    placeholder="微信 / 电话"
                    className="glass-input w-full px-2.5 py-1.5 text-[12px]"
                  />
                </div>
              </div>

              <div className="glass-subtle p-3 space-y-2">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-[12px]">远程协助专属 SSH 密钥对</span>
                  <button
                    type="button"
                    onClick={async () => {
                      try {
                        const res = await api.generateOperatorKeypair(vendorId || "vendor");
                        setSupportPrivPath(res.private_key_path);
                        setSupportPubkey(res.public_key_line);
                        pushToast("已生成服务商远程协助 Ed25519 密钥对");
                      } catch (e) {
                        pushToast(`生成失败: ${e}`, true);
                      }
                    }}
                    className="btn-ghost px-2.5 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer text-[var(--primary)]"
                  >
                    <KeyRound className="w-3.5 h-3.5" />
                    <span>一键生成密钥对</span>
                  </button>
                </div>
                <input
                  type="text"
                  value={supportPubkey}
                  onChange={(e) => setSupportPubkey(e.target.value)}
                  placeholder="ssh-ed25519 AAAA..."
                  className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[11px]"
                />
                <input
                  type="text"
                  value={supportPrivPath}
                  onChange={(e) => setSupportPrivPath(e.target.value)}
                  placeholder="本机私钥路径 ~/.ssh/id_ed25519_vendor_..."
                  className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[11px]"
                />
              </div>

              <div className="glass-subtle p-3 space-y-2">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-[12px]">内网反向中继服务器 (Relay)</span>
                  <button
                    type="button"
                    onClick={async () => {
                      try {
                        const res = await api.generateRelayKey();
                        setRelayPrivPem(res.private_key_pem);
                        setRelayPubPreview(res.public_key_line);
                        await copyText(res.public_key_line);
                        pushToast("已生成中继专用密钥并复制公钥（请部署至中继机）");
                      } catch (e) {
                        pushToast(`生成失败: ${e}`, true);
                      }
                    }}
                    className="btn-ghost px-2.5 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer text-[var(--primary)]"
                  >
                    <Wifi className="w-3.5 h-3.5" />
                    <span>生成中继密钥</span>
                  </button>
                </div>
                <div className="grid grid-cols-3 gap-2">
                  <input
                    type="text"
                    value={relayHost}
                    onChange={(e) => setRelayHost(e.target.value)}
                    placeholder="中继服务器公网 IP"
                    className="glass-input px-2.5 py-1.5 font-mono-code text-[11.5px]"
                  />
                  <input
                    type="number"
                    value={relayPort}
                    onChange={(e) => setRelayPort(e.target.value)}
                    placeholder="22"
                    className="glass-input px-2.5 py-1.5 font-mono-code text-[11.5px]"
                  />
                  <input
                    type="text"
                    value={relayUser}
                    onChange={(e) => setRelayUser(e.target.value)}
                    placeholder="prism-relay"
                    className="glass-input px-2.5 py-1.5 font-mono-code text-[11.5px]"
                  />
                </div>
                {relayPubPreview && (
                  <div className="flex items-center gap-2">
                    <input
                      type="text"
                      readOnly
                      value={relayPubPreview}
                      className="glass-input flex-1 px-2 py-1 font-mono-code text-[10.5px] text-[var(--fg-muted)]"
                    />
                    <button
                      type="button"
                      onClick={async () => {
                        await copyText(relayPubPreview);
                        pushToast("已复制中继公钥");
                      }}
                      className="btn-ghost px-2 py-1 text-[11px] cursor-pointer"
                    >
                      复制公钥
                    </button>
                  </div>
                )}
              </div>

              <div className="space-y-2">
                <div className="font-semibold text-[12px]">接收客户「一键求助」的群机器人 Webhook</div>
                <input
                  type="text"
                  value={helpWecom}
                  onChange={(e) => setHelpWecom(e.target.value)}
                  placeholder="企业微信 Webhook URL"
                  className="glass-input w-full px-2.5 py-1.5 font-mono-code text-[11.5px]"
                />
                <div className="grid grid-cols-3 gap-2">
                  <input
                    type="text"
                    value={helpDingUrl}
                    onChange={(e) => setHelpDingUrl(e.target.value)}
                    placeholder="钉钉 Webhook URL"
                    className="glass-input col-span-2 px-2.5 py-1.5 font-mono-code text-[11.5px]"
                  />
                  <input
                    type="password"
                    value={helpDingSecret}
                    onChange={(e) => setHelpDingSecret(e.target.value)}
                    placeholder="钉钉 Secret"
                    className="glass-input px-2.5 py-1.5 font-mono-code text-[11.5px]"
                  />
                </div>
                <div className="grid grid-cols-3 gap-2">
                  <input
                    type="text"
                    value={helpFeishuUrl}
                    onChange={(e) => setHelpFeishuUrl(e.target.value)}
                    placeholder="飞书 Webhook URL"
                    className="glass-input col-span-2 px-2.5 py-1.5 font-mono-code text-[11.5px]"
                  />
                  <input
                    type="password"
                    value={helpFeishuSecret}
                    onChange={(e) => setHelpFeishuSecret(e.target.value)}
                    placeholder="飞书 Secret"
                    className="glass-input px-2.5 py-1.5 font-mono-code text-[11.5px]"
                  />
                </div>
              </div>

              <label className="flex items-center gap-2 text-[12px] cursor-pointer">
                <input
                  type="checkbox"
                  checked={lowFreq}
                  onChange={(e) => setLowFreq(e.target.checked)}
                />
                <span>多客户大规模托管时自动开启后台节点低频巡检 (60s)</span>
              </label>

              <div className="flex items-center justify-between pt-2 border-t border-[var(--border)]">
                {vendorState.mode === "Operator" ? (
                  <button
                    type="button"
                    onClick={() => {
                      api.sendBackend({ type: "ExitOperatorMode" }).catch(() => {});
                      pushToast("已退出运维模式，恢复客户/个人模式");
                    }}
                    className="btn-danger px-3 py-1.5 text-[12px] cursor-pointer"
                  >
                    退出运维模式
                  </button>
                ) : (
                  <span />
                )}
                <button
                  type="button"
                  onClick={saveOperator}
                  className="btn-primary px-4 py-1.5 text-[12px] cursor-pointer"
                >
                  保存并启用运维模式
                </button>
              </div>
            </div>
          )}

          {/* TAB 3: Customer Registry & Online Relay Discovery */}
          {tab === "customers" && (
            <div className="space-y-3.5">
              {/* Online Relay Discovery */}
              <div className="glass-subtle p-3 space-y-2">
                <div className="flex items-center justify-between gap-2 flex-wrap">
                  <span className="font-semibold text-[12.5px]">在线内网穿透客户发现</span>
                  <div className="flex items-center gap-2">
                    <input
                      type="text"
                      value={relayRemoteUser}
                      onChange={(e) => setRelayRemoteUser(e.target.value)}
                      placeholder="远端登录用户"
                      className="glass-input px-2 py-1 text-[11px] font-mono-code w-24"
                    />
                    <button
                      type="button"
                      disabled={relayLoading}
                      onClick={() => {
                        setRelayLoading(true);
                        api
                          .sendBackend({ type: "RefreshOnlineRelayCustomers" })
                          .catch(() => setRelayLoading(false));
                      }}
                      className="btn-primary px-2.5 py-1 text-[11.5px] flex items-center gap-1 cursor-pointer"
                    >
                      {relayLoading ? (
                        <Loader2 className="w-3 h-3 animate-spin" />
                      ) : (
                        <RefreshCw className="w-3 h-3" />
                      )}
                      <span>扫描在线隧道</span>
                    </button>
                  </div>
                </div>

                {onlineRelay && "Err" in onlineRelay && (
                  <div className="text-[11.5px] text-[var(--destructive)]">{onlineRelay.Err}</div>
                )}

                {onlineRelay && "Ok" in onlineRelay && (
                  <div className="space-y-1.5">
                    {onlineRelay.Ok.length === 0 ? (
                      <div className="text-[11.5px] text-[var(--fg-muted)]">
                        当前无在线的内网穿透客户隧道。
                      </div>
                    ) : (
                      onlineRelay.Ok.map((rc) => (
                        <div
                          key={rc.customer_id}
                          className="flex items-center justify-between gap-2 bg-[rgba(var(--card-rgb),0.75)] px-2.5 py-2 rounded-lg text-[11.5px]"
                        >
                          <div className="min-w-0">
                            <div className="font-semibold">
                              {rc.customer_name || rc.customer_id}{" "}
                              <span className="font-mono-code text-[10.5px] text-[var(--fg-muted)]">
                                ({rc.customer_id})
                              </span>
                            </div>
                            <div className="font-mono-code text-[10.5px] text-[var(--fg-muted)] truncate">
                              {rc.socket_path}
                            </div>
                          </div>
                          <button
                            type="button"
                            onClick={() => {
                              api
                                .sendBackend({
                                  type: "ConnectRelayCustomer",
                                  data: {
                                    customer_id: rc.customer_id,
                                    customer_name: rc.customer_name || rc.customer_id,
                                    remote_user: relayRemoteUser.trim() || "root",
                                    relay_jump_alias: `prism-relay-${vendorState.operator?.profile.vendor_id ?? "host"}`,
                                    socket_path: rc.socket_path,
                                  },
                                })
                                .catch(() => {});
                              pushToast(`正在接入内网客户「${rc.customer_name || rc.customer_id}」`);
                            }}
                            className="btn-primary px-2.5 py-1 text-[11px] shrink-0 cursor-pointer"
                          >
                            一键接入
                          </button>
                        </div>
                      ))
                    )}
                  </div>
                )}
              </div>

              {/* Add Customer Form */}
              <div className="glass-subtle p-3 space-y-2">
                <div className="font-semibold text-[12px]">新增客户档案并签发绑定码</div>
                <div className="grid grid-cols-2 sm:grid-cols-4 gap-2">
                  <input
                    type="text"
                    value={custId}
                    onChange={(e) => setCustId(e.target.value)}
                    placeholder="客户 ID (如 cust-01)"
                    className="glass-input px-2.5 py-1.5 font-mono-code text-[11.5px]"
                  />
                  <input
                    type="text"
                    value={custName}
                    onChange={(e) => setCustName(e.target.value)}
                    placeholder="客户名称"
                    className="glass-input px-2.5 py-1.5 text-[11.5px]"
                  />
                  <input
                    type="text"
                    value={custContact}
                    onChange={(e) => setCustContact(e.target.value)}
                    placeholder="联系人 (可选)"
                    className="glass-input px-2.5 py-1.5 text-[11.5px]"
                  />
                  <select
                    value={custAccess}
                    onChange={(e) => setCustAccess(e.target.value as CustomerAccessMode)}
                    className="glass-input px-2 py-1.5 text-[11.5px]"
                  >
                    <option value="Direct">公网直连</option>
                    <option value="Relay">内网中继穿透</option>
                  </select>
                </div>
                <div className="flex gap-2">
                  <input
                    type="text"
                    value={custNotes}
                    onChange={(e) => setCustNotes(e.target.value)}
                    placeholder="备注信息 (可选)"
                    className="glass-input flex-1 px-2.5 py-1.5 text-[11.5px]"
                  />
                  <button
                    type="button"
                    onClick={addCustomerRecord}
                    className="btn-primary px-3 py-1.5 text-[11.5px] flex items-center gap-1 cursor-pointer"
                  >
                    <Plus className="w-3.5 h-3.5" />
                    <span>保存客户</span>
                  </button>
                </div>
              </div>

              {/* Customer List */}
              <div className="space-y-1.5">
                {vendorState.customers.customers.map((rec) => (
                  <div
                    key={rec.customer_id}
                    className="glass-card px-3 py-2 flex items-center justify-between gap-2 text-[12px]"
                  >
                    <div className="min-w-0">
                      <div className="font-semibold">
                        {rec.customer_name}{" "}
                        <span className="font-mono-code text-[11px] text-[var(--fg-muted)]">
                          ({rec.customer_id})
                        </span>{" "}
                        <span className="text-[10.5px] px-1.5 py-0.5 rounded bg-[rgba(var(--sec-rgb),0.6)]">
                          {rec.access_mode === "Relay" ? "内网穿透" : "直连"}
                        </span>
                      </div>
                      {(rec.contact || rec.notes) && (
                        <div className="text-[11px] text-[var(--fg-muted)]">
                          {rec.contact} {rec.notes}
                        </div>
                      )}
                    </div>
                    <div className="flex items-center gap-1.5 shrink-0">
                      <button
                        type="button"
                        onClick={() => genCodeForCustomer(rec)}
                        className="btn-ghost px-2.5 py-1 text-[11px] text-[var(--primary)] cursor-pointer"
                      >
                        生成绑定码
                      </button>
                      <button
                        type="button"
                        onClick={() => deleteCustomerRecord(rec.customer_id)}
                        className="btn-ghost p-1 text-[var(--destructive)] cursor-pointer"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    </div>
                  </div>
                ))}
              </div>

              {generatedCode && (
                <div className="rounded-xl p-3 bg-[color-mix(in_srgb,var(--primary)_9%,transparent)] border border-[color-mix(in_srgb,var(--primary)_30%,transparent)] space-y-1.5">
                  <div className="flex items-center justify-between text-[12px] font-semibold">
                    <span>客户「{generatedCode.name}」的专属绑定码：</span>
                    <button
                      type="button"
                      onClick={async () => {
                        await copyText(generatedCode.code);
                        pushToast("已复制绑定码");
                      }}
                      className="btn-primary px-2 py-0.5 text-[11px] flex items-center gap-1 cursor-pointer"
                    >
                      <Copy className="w-3 h-3" />
                      <span>复制</span>
                    </button>
                  </div>
                  <pre className="font-mono-code text-[10.5px] break-all whitespace-pre-wrap selectable">
                    {generatedCode.code}
                  </pre>
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
};

export const AssistAuditModal: React.FC = () => {
  const activeModal = useAppStore((s) => s.activeModal);
  const closeModal = useAppStore((s) => s.closeModal);
  const auditView = useAppStore((s) => s.assistAuditView);
  const loading = useAppStore((s) => s.assistAuditLoading);

  if (activeModal?.kind !== "assistAudit") return null;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-[var(--scrim)] backdrop-blur-xs">
      <div className="glass-modal w-full max-w-2xl max-h-[85vh] flex flex-col overflow-hidden">
        <div className="px-4 py-3 border-b border-[var(--border)] flex items-center justify-between">
          <div className="flex items-center gap-2">
            <ShieldCheck className="w-4 h-4 text-[var(--primary)]" />
            <span className="font-semibold text-[14px]">
              远端服务商操作审计日志（{activeModal.alias}）
            </span>
          </div>
          <button type="button" onClick={closeModal} className="btn-ghost p-1 cursor-pointer">
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-4 space-y-3.5 text-[12px] selectable">
          {loading || !auditView ? (
            <div className="py-10 flex items-center justify-center gap-2 text-[var(--fg-muted)]">
              <Loader2 className="w-4 h-4 animate-spin text-[var(--primary)]" />
              <span>正在拉取远端 ~/.prismdock/vendor-audit.log 与系统 SSH 登录记录...</span>
            </div>
          ) : (
            <>
              <div className="glass-subtle p-3 space-y-1">
                <div>服务商：{auditView.vendor_name}</div>
                <div className="font-mono-code text-[11px] text-[var(--fg-muted)]">
                  公钥指纹：{auditView.vendor_fingerprint || "-"}
                </div>
                {auditView.note && (
                  <div className="text-[11.5px] text-[var(--warning)]">{auditView.note}</div>
                )}
              </div>

              <div className="space-y-1.5">
                <div className="font-semibold">
                  远端审计记录 ({auditView.audit_entries.length})
                </div>
                {auditView.audit_entries.length === 0 ? (
                  <p className="text-[var(--fg-muted)]">暂无服务商操作记录。</p>
                ) : (
                  <div className="space-y-1">
                    {auditView.audit_entries.map((e, i) => (
                      <div
                        key={i}
                        className="px-2.5 py-1.5 rounded-lg bg-[rgba(var(--sec-rgb),0.3)] flex items-center justify-between gap-2"
                      >
                        <div>
                          <span className="font-semibold mr-1.5">{e.action}</span>
                          <span className="text-[var(--fg-secondary)]">{e.summary}</span>
                        </div>
                        <span className="font-mono-code text-[10.5px] text-[var(--fg-muted)] shrink-0">
                          {e.ts}
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </div>

              <div className="space-y-1.5">
                <div className="font-semibold">
                  系统 SSH 登录日志匹配 ({auditView.login_entries.length})
                </div>
                {auditView.login_entries.length === 0 ? (
                  <p className="text-[var(--fg-muted)]">近期系统认证日志中无该指纹登录记录。</p>
                ) : (
                  <pre className="p-2.5 rounded-lg bg-[rgba(var(--code-rgb),0.95)] font-mono-code text-[10.5px] max-h-48 overflow-y-auto whitespace-pre-wrap break-all">
                    {auditView.login_entries.map((l) => l.line).join("\n")}
                  </pre>
                )}
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
};
