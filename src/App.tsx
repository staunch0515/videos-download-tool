import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { Sidebar } from "./components/Sidebar";
import { BrowsePage } from "./components/BrowsePage";
import { DownloadPage } from "./components/DownloadPage";
import { UploadPage } from "./components/UploadPage";
import { TasksPage } from "./components/TasksPage";
import { SettingsPage } from "./components/SettingsPage";
import { isVideoPath } from "./format";
import type { DownloadEvent, PageId, R2Connection, Task, ToolStatus } from "./types";
import "./styles.css";

function App() {
  const [page, setPage] = useState<PageId>("browse");
  const [tools, setTools] = useState<ToolStatus | null>(null);
  const [conn, setConn] = useState<R2Connection | null>(null);
  const [prefix, setPrefix] = useState("");
  const [refreshKey, setRefreshKey] = useState(0);
  const [tasks, setTasks] = useState<Task[]>([]);
  const [pendingPath, setPendingPath] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [dropHint, setDropHint] = useState("");

  const connected = !!conn && !!conn.config.bucket && conn.has_credentials;
  const activeTasks = tasks.filter((t) => t.status === "downloading" || t.status === "uploading").length;
  const folderLabel = prefix === "" ? "根目录" : prefix.replace(/\/$/, "");

  // Startup: tool detection and saved connection. Send the user to settings if not connected.
  useEffect(() => {
    invoke<ToolStatus>("check_tools")
      .then(setTools)
      .catch(() => setTools({ ytdlp: null, ffmpeg: null }));
    invoke<R2Connection>("r2_get_config").then((c) => {
      setConn(c);
      if (!c.config.bucket || !c.has_credentials) setPage("settings");
    });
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

  // Files dropped anywhere in the window go to the upload page.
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
            setPage("upload");
          } else {
            setDropHint("请拖入视频文件（mp4、mov、m4v、mkv、webm 或 avi）");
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

  function addTask(task: Task) {
    setTasks((prev) => [task, ...prev]);
  }

  function handleSaved(c: R2Connection) {
    setConn(c);
    setPrefix("");
    setRefreshKey((k) => k + 1);
  }

  const pageTitleFallback = !connected && page !== "settings";

  return (
    <div className="shell">
      <Sidebar
        page={page}
        onNavigate={setPage}
        activeTasks={activeTasks}
        connected={connected}
        bucket={conn?.config.bucket ?? ""}
      />

      <main className="main">
        {tools?.ytdlp === null && (
          <div className="banner error topbanner">
            未检测到 yt-dlp。macOS 请运行 <code>brew install yt-dlp</code>；Windows 请使用完整安装包。
          </div>
        )}
        {tools?.ffmpeg === null && (
          <div className="banner warn topbanner">
            未检测到 ffmpeg，最佳画质可能无法合并音视频。macOS 可运行 <code>brew install ffmpeg</code>；Windows 请使用完整安装包。
          </div>
        )}
        {pageTitleFallback && (
          <div className="banner warn topbanner">尚未连接存储桶，请先到“设置”页面完成连接。</div>
        )}

        <div className="content">
          {page === "browse" && (
            <BrowsePage connected={connected} prefix={prefix} onPrefixChange={setPrefix} refreshKey={refreshKey} />
          )}
          {page === "download" && (
            <DownloadPage
              connected={connected}
              folderLabel={folderLabel}
              tasks={tasks}
              onTaskAdd={addTask}
            />
          )}
          {page === "upload" && (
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
          {page === "tasks" && (
            <TasksPage
              tasks={tasks}
              onClearFinished={() =>
                setTasks((prev) => prev.filter((t) => t.status === "downloading" || t.status === "uploading"))
              }
            />
          )}
          {page === "settings" && <SettingsPage conn={conn} onSaved={handleSaved} />}
        </div>
      </main>

      {dragging && (
        <div className="drop-overlay">
          <div className="drop-card">松开以选择要上传的视频</div>
        </div>
      )}
      {dropHint && <div className="toast">{dropHint}</div>}
    </div>
  );
}

export default App;
