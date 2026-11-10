import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { R2Connection } from "../types";

type Props = {
  conn: R2Connection | null;
  onSaved: (conn: R2Connection) => void;
};

export function SettingsPage({ conn, onSaved }: Props) {
  const [form, setForm] = useState({
    dashboardUrl: "",
    publicBaseUrl: "",
    uploaderName: "",
    accessKeyId: "",
    secret: "",
  });
  const [error, setError] = useState("");
  const [saved, setSaved] = useState(false);

  // Fill the form from the saved configuration once it loads.
  useEffect(() => {
    if (!conn) return;
    setForm((f) => ({
      ...f,
      dashboardUrl: conn.config.dashboard_url,
      publicBaseUrl: conn.config.public_base_url,
      uploaderName: conn.config.uploader_name,
    }));
  }, [conn]);

  async function save() {
    setError("");
    setSaved(false);
    try {
      const c = await invoke<R2Connection>("r2_save_config", {
        dashboardUrl: form.dashboardUrl,
        publicBaseUrl: form.publicBaseUrl,
        uploaderName: form.uploaderName,
        accessKeyId: form.accessKeyId,
        secretAccessKey: form.secret,
      });
      setForm((f) => ({ ...f, accessKeyId: "", secret: "" }));
      setSaved(true);
      onSaved(c);
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <div className="page">
      <h1 className="page-title">设置</h1>
      <p className="page-sub">连接 R2 存储桶。凭证保存在系统凭据库中（macOS 钥匙串 / Windows 凭据管理器），不会写入配置文件。</p>

      <section className="card settings">
        <label className="field">
          存储桶链接（Cloudflare 控制台中的 R2 存储桶地址，或 S3 API 地址）
          <input
            value={form.dashboardUrl}
            onChange={(e) => setForm({ ...form, dashboardUrl: e.currentTarget.value })}
            placeholder="https://<账户ID>.r2.cloudflarestorage.com/<存储桶名>"
          />
        </label>
        <label className="field">
          公开访问地址（用于播放，留空则不能播放）
          <input
            value={form.publicBaseUrl}
            onChange={(e) => setForm({ ...form, publicBaseUrl: e.currentTarget.value })}
            placeholder="https://pub-xxxx.r2.dev 或自定义域名"
          />
        </label>
        <label className="field">
          上传者名称（会记录在每个上传的视频上）
          <input
            value={form.uploaderName}
            onChange={(e) => setForm({ ...form, uploaderName: e.currentTarget.value })}
            placeholder="例如：张三"
          />
        </label>
        <div className="stack">
          <label className="field">
            Access Key ID{" "}
            {conn?.has_credentials && <span className="hint">（已保存，留空则不修改）</span>}
            <input
              value={form.accessKeyId}
              onChange={(e) => setForm({ ...form, accessKeyId: e.currentTarget.value })}
              autoComplete="off"
            />
          </label>
          <label className="field">
            Secret Access Key
            <input
              type="password"
              value={form.secret}
              onChange={(e) => setForm({ ...form, secret: e.currentTarget.value })}
              autoComplete="off"
            />
          </label>
        </div>

        {error && <div className="banner error">{error}</div>}
        {saved && <div className="banner ok">已保存。</div>}

        <div className="actions">
          <button onClick={save} disabled={!form.dashboardUrl.trim() || !form.uploaderName.trim()}>
            保存并连接
          </button>
        </div>
      </section>
    </div>
  );
}
