import { useEffect, useRef, useState } from "react";
import type { PointerEvent as ReactPointerEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { ask, save } from "@tauri-apps/plugin-dialog";
import { FolderTree } from "./components/FolderTree";
import { BrowsePage } from "./components/BrowsePage";
import { PlayerPanel } from "./components/PlayerPanel";
import { TaskBar } from "./components/TaskBar";
import { DownloadPage } from "./components/DownloadPage";
import { UploadPage } from "./components/UploadPage";
import { SettingsPage } from "./components/SettingsPage";
import { isVideoPath } from "./format";
import type { DownloadEvent, R2Connection, Task, ToolStatus, VideoEntry } from "./types";
import "./styles.css";
import "./layout.css";

type Tab = "list" | "download" | "upload";

const TABS: { id: Tab; label: string }[] = [
  { id: "list", label: "📋 List" },
  { id: "download", label: "🔗 Download" },
  { id: "upload", label: "⬆️ Upload" },
];

const TREE_KEY = "tree-width.v1";
const TREE_MIN = 160;
const TREE_MAX = 640;
const PLAYER_MIN = 160;
const PLAYER_MAX = 900;
const TASK_MIN = 90;
const TASK_MAX = 520;

/** Reads a saved height, falling back to the default and clamping to the allowed range. */
function loadHeight(key: string, def: number, min: number, max: number): number {
  try {
    const n = Number(localStorage.getItem(key));
    if (Number.isFinite(n) && n > 0) return Math.min(max, Math.max(min, n));
  } catch {
    /* storage unavailable */
  }
  return def;
}

const SETTINGS_KEY = "settings-size.v1";
const SETTINGS_MIN_W = 420;
const SETTINGS_MIN_H = 360;

function loadSettingsSize(): { w: number; h: number } {
  try {
    const raw = localStorage.getItem(SETTINGS_KEY);
    if (raw) {
      const p = JSON.parse(raw) as { w?: number; h?: number };
      if (typeof p.w === "number" && typeof p.h === "number") return { w: p.w, h: p.h };
    }
  } catch {
    /* storage unavailable */
  }
  return { w: 720, h: 0 }; // h = 0 means "fit content"
}

function loadTreeWidth(): number {
  try {
    const n = Number(localStorage.getItem(TREE_KEY));
    if (Number.isFinite(n) && n > 0) return Math.min(TREE_MAX, Math.max(TREE_MIN, n));
  } catch {
    /* storage unavailable */
  }
  return 220;
}

/** "根目录 / ads / 2026" style crumbs for the path bar. */
function crumbs(prefix: string): { label: string; prefix: string }[] {
  const parts = prefix.split("/").filter(Boolean);
  const out = [{ label: "root", prefix: "" }];
  let acc = "";
  for (const p of parts) {
    acc += `${p}/`;
    out.push({ label: p, prefix: acc });
  }
  return out;
}

function App() {
  const [tab, setTab] = useState<Tab>("list");
  const [tools, setTools] = useState<ToolStatus | null>(null);
  const [conn, setConn] = useState<R2Connection | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [prefix, setPrefix] = useState("");
  const [refreshKey, setRefreshKey] = useState(0);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<VideoEntry | null>(null);
  const [listCount, setListCount] = useState<number | null>(null);
  const [treeWidth, setTreeWidth] = useState<number>(loadTreeWidth);
  const [playerH, setPlayerH] = useState(() => loadHeight("player-h.v2", 340, PLAYER_MIN, PLAYER_MAX));
  const [taskH, setTaskH] = useState(() => loadHeight("task-h.v1", 170, TASK_MIN, TASK_MAX));
  const [tasks, setTasks] = useState<Task[]>([]);
  const [pendingPath, setPendingPath] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [dropHint, setDropHint] = useState("");
  const [notice, setNotice] = useState("");
  const [settingsSize, setSettingsSize] = useState<{ w: number; h: number }>(loadSettingsSize);

  const connected = !!conn && !!conn.config.gateway_url && conn.has_token;
  const folderLabel = prefix === "" ? "root" : prefix.replace(/\/$/, "");

  // Startup: tool detection and saved connection. Open settings if not connected yet.
  useEffect(() => {
    invoke<ToolStatus>("check_tools")
      .then(setTools)
      .catch(() => setTools({ ytdlp: null, ffmpeg: null }));
    invoke<R2Connection>("r2_get_config").then((c) => {
      setConn(c);
      if (!c.config.gateway_url || !c.has_token) setSettingsOpen(true);
    });
  }, []);

  // "Settings…" in the native app menu opens the settings window.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    listen("open-settings", () => setSettingsOpen(true)).then((f) => {
      if (disposed) f();
      else unlisten = f;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // Download progress and status events from the backend.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    listen<DownloadEvent>("download-event", ({ payload: ev }) => {
      const patch: Partial<Task> | null =
        ev.kind === "progress"
          ? { percent: ev.percent ?? undefined, speed: ev.speed ?? undefined, eta: ev.eta ?? undefined }
          : ev.kind === "uploading"
            ? { status: "uploading", percent: 100 }
            : ev.kind === "done"
              ? { status: "done", url: ev.path, percent: 100 }
              : ev.kind === "failed"
                ? { status: "failed", message: ev.message }
                : { status: "cancelled" };
      if (patch) updateTask(ev.id, patch);
      if (ev.kind === "done") setRefreshKey((k) => k + 1);
    }).then((f) => {
      if (disposed) f();
      else unlisten = f;
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // Files dropped anywhere in the window go to the upload tab.
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        const p = event.payload;
        if (p.type === "over") {
          setDragging(true);
        } else if (p.type === "leave") {
          setDragging(false);
        } else if (p.type === "drop") {
          setDragging(false);
          const video = p.paths.find(isVideoPath);
          if (video) {
            setPendingPath(video);
            setTab("upload");
          } else {
            setDropHint("Drop a video file (mp4, mov, m4v, mkv, webm or avi)");
            setTimeout(() => setDropHint(""), 2500);
          }
        }
      })
      .then((f) => {
        if (disposed) f();
        else unlisten = f;
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  function updateTask(id: string, patch: Partial<Task>) {
    setTasks((prev) => prev.map((t) => (t.id === id ? { ...t, ...patch } : t)));
  }

  function notify(msg: string) {
    setNotice(msg);
    setTimeout(() => setNotice(""), 3500);
  }

  // Delete the selected video after confirmation.
  async function deleteVideo(v: VideoEntry) {
    const ok = await ask(`Delete "${v.name}"?\nThis cannot be undone.`, { title: "Delete video", kind: "warning" });
    if (!ok) return;
    try {
      await invoke("r2_delete", { key: v.key });
      setSelected(null);
      setRefreshKey((k) => k + 1);
      notify(`Deleted ${v.name}`);
    } catch (e) {
      notify(`Delete failed: ${String(e)}`);
    }
  }

  // Save a copy of the video to a location the user picks.
  async function downloadVideo(v: VideoEntry) {
    const dest = await save({ defaultPath: v.name });
    if (!dest) return;
    const id = crypto.randomUUID();
    addTask({ id, title: `Download: ${v.name}`, status: "downloading", percent: 0 });
    try {
      await invoke("r2_download", { key: v.key, dest });
      updateTask(id, { status: "done", url: dest, percent: 100 });
    } catch (e) {
      updateTask(id, { status: "failed", message: String(e) });
    }
  }

  function addTask(task: Task) {
    setTasks((prev) => [task, ...prev]);
  }

  function handleSaved(c: R2Connection) {
    setConn(c);
    setPrefix("");
    setRefreshKey((k) => k + 1);
    setSettingsOpen(false);
  }

  // ----- tree splitter -----
  const widthRef = useRef(treeWidth);
  widthRef.current = treeWidth;

  function startTreeDrag(e: ReactPointerEvent<HTMLDivElement>) {
    e.preventDefault();
    const startX = e.clientX;
    const start = widthRef.current;
    document.body.classList.add("resizing");
    const move = (ev: PointerEvent) => {
      setTreeWidth(Math.min(TREE_MAX, Math.max(TREE_MIN, start + ev.clientX - startX)));
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      document.body.classList.remove("resizing");
      try {
        localStorage.setItem(TREE_KEY, String(widthRef.current));
      } catch {
        /* storage unavailable */
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  // ----- horizontal splitters: drag up to make the player or the task bar taller -----
  function startHDrag(which: "player" | "task") {
    return (e: ReactPointerEvent<HTMLDivElement>) => {
      e.preventDefault();
      const startY = e.clientY;
      const start = which === "player" ? playerH : taskH;
      const min = which === "player" ? PLAYER_MIN : TASK_MIN;
      const max = which === "player" ? PLAYER_MAX : TASK_MAX;
      const key = which === "player" ? "player-h.v2" : "task-h.v1";
      let latest = start;
      document.body.classList.add("resizing-y");
      const move = (ev: PointerEvent) => {
        latest = Math.min(max, Math.max(min, start + (startY - ev.clientY)));
        if (which === "player") setPlayerH(latest);
        else setTaskH(latest);
      };
      const up = () => {
        window.removeEventListener("pointermove", move);
        window.removeEventListener("pointerup", up);
        document.body.classList.remove("resizing-y");
        try {
          localStorage.setItem(key, String(latest));
        } catch {
          /* storage unavailable */
        }
      };
      window.addEventListener("pointermove", move);
      window.addEventListener("pointerup", up);
    };
  }

  // ----- settings window: drag the bottom-right corner to resize -----
  function startSettingsResize(e: ReactPointerEvent<HTMLDivElement>) {
    e.preventDefault();
    const startX = e.clientX;
    const startY = e.clientY;
    const modal = (e.currentTarget.parentElement as HTMLElement | null);
    const rect = modal?.getBoundingClientRect();
    const startW = rect?.width ?? settingsSize.w;
    const startH = rect?.height ?? 480;
    let latest = { w: startW, h: startH };
    document.body.classList.add("resizing");
    const move = (ev: PointerEvent) => {
      latest = {
        w: Math.min(window.innerWidth - 24, Math.max(SETTINGS_MIN_W, startW + (ev.clientX - startX))),
        h: Math.min(window.innerHeight - 24, Math.max(SETTINGS_MIN_H, startH + (ev.clientY - startY))),
      };
      setSettingsSize(latest);
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      document.body.classList.remove("resizing");
      try {
        localStorage.setItem(SETTINGS_KEY, JSON.stringify(latest));
      } catch {
        /* storage unavailable */
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  const activeTasks = tasks.filter((t) => t.status === "downloading" || t.status === "uploading").length;
  const ytdlpMissing = tools !== null && tools.ytdlp === null;
  const ffmpegMissing = tools !== null && tools.ffmpeg === null;

  return (
    <div className="app-root">
      {/* ---------- top global bar ---------- */}
      <header className="top-bar">
        <span className="app-name">Vioros</span>
        <input
          className="global-search"
          value={query}
          onChange={(e) => setQuery(e.currentTarget.value)}
          placeholder="Search file name, title or uploader"
          disabled={!connected}
        />
        <button className="settings-btn top-settings" title="Settings" aria-label="Settings" onClick={() => setSettingsOpen(true)}>
          ⚙️
        </button>
      </header>

      {(ytdlpMissing || ffmpegMissing) && (
        <div className="notice-row">
          {ytdlpMissing && <div className="banner error">yt-dlp not found. Downloads are unavailable.</div>}
          {ffmpegMissing && <div className="banner warn">ffmpeg not found. Best quality may not be able to merge audio and video.</div>}
        </div>
      )}

      {/* ---------- main: tree on the left, content on the right ---------- */}
      <div className="body-row">
        <aside className="tree-col" style={{ width: treeWidth }}>
          <div className="col-head tree-head">📁 Video storage</div>
          <div className="tree-scroll">
            <FolderTree connected={connected} selected={prefix} refreshKey={refreshKey} onSelect={(p) => setPrefix(p)} />
          </div>
        </aside>

        <div className="splitter-v" onPointerDown={startTreeDrag} role="separator" aria-orientation="vertical" />

        <section className="main-col">
          <div className="col-head path-bar">
            📍 Current:
            <span className="crumbs">
              {crumbs(prefix).map((c, i, arr) => (
                <span key={c.prefix}>
                  <button className="crumb" onClick={() => setPrefix(c.prefix)} disabled={i === arr.length - 1}>
                    {c.label}
                  </button>
                  {i < arr.length - 1 && <span className="sep">/</span>}
                </span>
              ))}
            </span>
          </div>

          <nav className="sub-tabs">
            {TABS.map((t) => (
              <button
                key={t.id}
                className={`sub-tab${tab === t.id ? " active" : ""}`}
                onClick={() => setTab(t.id)}
              >
                {t.label}
                {t.id === "list" && listCount !== null ? ` (${listCount})` : ""}
              </button>
            ))}
          </nav>

          <div className="tab-body">
            {tab === "list" && (
              <BrowsePage
                connected={connected}
                prefix={prefix}
                refreshKey={refreshKey}
                query={query}
                selected={selected}
                onSelect={setSelected}
                onCountChange={setListCount}
              />
            )}
            {tab === "download" && (
              <DownloadPage connected={connected} folderLabel={folderLabel} tasks={tasks} onTaskAdd={addTask} />
            )}
            {tab === "upload" && (
              <UploadPage
                connected={connected}
                folderPrefix={prefix}
                folderLabel={folderLabel}
                pendingPath={pendingPath}
                onPendingConsumed={() => setPendingPath(null)}
                onTaskAdd={addTask}
                onTaskUpdate={updateTask}
                onUploaded={() => setRefreshKey((k) => k + 1)}
              />
            )}
          </div>

          <div className="splitter-h" onPointerDown={startHDrag("player")} role="separator" aria-orientation="horizontal" />

          {/* Always visible across tabs; sits above the task bar. */}
          <PlayerPanel
            video={selected}
            style={{ height: playerH }}
            onDownload={downloadVideo}
            onDelete={deleteVideo}
            onChanged={() => setRefreshKey((k) => k + 1)}
          />
        </section>
      </div>

      <div className="splitter-h" onPointerDown={startHDrag("task")} role="separator" aria-orientation="horizontal" />

      <TaskBar
        style={{ height: taskH, maxHeight: "none" }}
        tasks={tasks}
        onClearFinished={() =>
          setTasks((prev) => prev.filter((t) => t.status === "downloading" || t.status === "uploading"))
        }
      />

      {/* ---------- status bar ---------- */}
      <footer className="status-bar">
        <div className="status-conn">
          <span className={`status-dot${connected ? " ok" : ""}`} />
          <span>{connected ? `Connected as ${conn?.config.name}` : "Not connected"}</span>
          {activeTasks > 0 && <span className="hint">· {activeTasks} task(s) running</span>}
        </div>
      </footer>

      {/* ---------- settings modal ---------- */}
      {settingsOpen && (
        <div className="modal-bg" onClick={() => connected && setSettingsOpen(false)}>
          <div
            className="modal"
            onClick={(e) => e.stopPropagation()}
            style={{
              width: Math.min(window.innerWidth - 24, settingsSize.w),
              maxWidth: "none",
              ...(settingsSize.h > 0 ? { height: Math.min(window.innerHeight - 24, settingsSize.h), maxHeight: "none" } : {}),
            }}
          >
            <div className="modal-head">
              <span className="modal-title">Settings</span>
              {connected && (
                <button className="modal-close" onClick={() => setSettingsOpen(false)} aria-label="Close">
                  ×
                </button>
              )}
            </div>
            <div className="modal-body">
              <SettingsPage conn={conn} onSaved={handleSaved} />
            </div>
            <div className="modal-resize" onPointerDown={startSettingsResize} role="separator" aria-label="Resize settings window" />
          </div>
        </div>
      )}

      {dragging && (
        <div className="drop-overlay">
          <div className="drop-card">Release to select a video to upload</div>
        </div>
      )}
      {dropHint && <div className="toast">{dropHint}</div>}
      {notice && <div className="toast">{notice}</div>}
    </div>
  );
}

export default App;
