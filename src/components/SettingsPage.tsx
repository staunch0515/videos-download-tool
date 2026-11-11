import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { R2Connection } from "../types";

type Props = {
  conn: R2Connection | null;
  onSaved: (conn: R2Connection) => void;
};

export function SettingsPage({ conn, onSaved }: Props) {
  const [form, setForm] = useState({ gatewayUrl: "", publicBaseUrl: "", token: "" });
  const [error, setError] = useState("");
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);

  // Fill the form from the saved configuration once it loads.
  useEffect(() => {
    if (!conn) return;
    setForm((f) => ({
      ...f,
      gatewayUrl: conn.config.gateway_url,
      publicBaseUrl: conn.config.public_base_url,
    }));
  }, [conn]);

  async function save() {
    setError("");
    setSaved(false);
    setBusy(true);
    try {
      const c = await invoke<R2Connection>("r2_save_config", {
        gatewayUrl: form.gatewayUrl,
        publicBaseUrl: form.publicBaseUrl,
        token: form.token,
      });
      setForm((f) => ({ ...f, token: "" }));
      setSaved(true);
      onSaved(c);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="page">
      <h1 className="page-title">Settings</h1>
      <p className="page-sub">
        Connect to the Vioros gateway with your personal token. The token is stored in the system
        credential store, never in a config file.
      </p>

      <section className="card settings">
        <label className="field">
          Gateway address
          <input
            value={form.gatewayUrl}
            onChange={(e) => setForm({ ...form, gatewayUrl: e.currentTarget.value })}
            placeholder="https://videos-upload-gateway.<subdomain>.workers.dev"
          />
        </label>
        <label className="field">
          Public access URL (for playback; leave empty to disable playback)
          <input
            value={form.publicBaseUrl}
            onChange={(e) => setForm({ ...form, publicBaseUrl: e.currentTarget.value })}
            placeholder="https://pub-xxxx.r2.dev or a custom domain"
          />
        </label>
        <label className="field">
          Personal token {conn?.has_token && <span className="hint">(saved; leave blank to keep)</span>}
          <input
            type="password"
            value={form.token}
            onChange={(e) => setForm({ ...form, token: e.currentTarget.value })}
            autoComplete="off"
          />
        </label>

        {conn?.has_token && conn.config.name && (
          <div className="hint">Signed in as {conn.config.name}</div>
        )}
        {error && <div className="banner error">{error}</div>}
        {saved && <div className="banner ok">Saved.</div>}

        <div className="actions">
          <button onClick={save} disabled={busy || !form.gatewayUrl.trim() || (!form.token.trim() && !conn?.has_token)}>
            {busy ? "Checking…" : "Save and connect"}
          </button>
        </div>
      </section>
    </div>
  );
}
