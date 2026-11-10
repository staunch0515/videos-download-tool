import { useEffect, useMemo, useRef, useState } from "react";
import type { PointerEvent as ReactPointerEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { FolderTree } from "./FolderTree";
import { formatBytes, formatDuration, formatTime } from "../format";
import type { Listing, VideoEntry } from "../types";

type Props = {
  connected: boolean;
  prefix: string;
  onPrefixChange: (prefix: string) => void;
  refreshKey: number;
};

const LAYOUT_KEY = "browse-layout.v2";
const TREE_MIN = 140;
const TREE_MAX = 480;
const DETAIL_MIN = 260;
const DETAIL_MAX = 760;
// The middle list always keeps at least this much width; the side panels shrink to fit.
const LIST_MIN = 320;
const SIDEBAR_W = 190;
const SPLITTER_W = 6;

/** Largest detail width that still leaves LIST_MIN for the list, at the current window size. */
function maxDetail(tree: number): number {
  const room = window.innerWidth - SIDEBAR_W - tree - 2 * SPLITTER_W - LIST_MIN;
  return Math.max(DETAIL_MIN, Math.min(DETAIL_MAX, room));
}

/** Largest tree width that still leaves room for the list and the detail panel. */
function maxTree(detail: number): number {
  const room = window.innerWidth - SIDEBAR_W - detail - 2 * SPLITTER_W - LIST_MIN;
  return Math.max(TREE_MIN, Math.min(TREE_MAX, room));
}

type Layout = { tree: number; detail: number };

function loadLayout(): Layout {
  try {
    const raw = localStorage.getItem(LAYOUT_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<Layout>;
      const tree = clamp(parsed.tree ?? 220, TREE_MIN, TREE_MAX);
      return { tree, detail: clamp(parsed.detail ?? 420, DETAIL_MIN, maxDetail(tree)) };
    }
  } catch {
    /* ignore unreadable storage */
  }
  return { tree: 220, detail: 420 };
}

function saveLayout(layout: Layout) {
  try {
    localStorage.setItem(LAYOUT_KEY, JSON.stringify(layout));
  } catch {
    /* storage unavailable */
  }
}

function clamp(n: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, n));
}

function crumbs(prefix: string): { label: string; prefix: string }[] {
  const parts = prefix.split("/").filter(Boolean);
  const out = [{ label: "根目录", prefix: "" }];
  let acc = "";
  for (const p of parts) {
    acc += `${p}/`;
    out.push({ label: p, prefix: acc });
  }
  return out;
}

export function BrowsePage({ connected, prefix, onPrefixChange, refreshKey }: Props) {
  const [listing, setListing] = useState<Listing | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<VideoEntry | null>(null);
  const [layout, setLayout] = useState<Layout>(loadLayout);
  // Each request gets a number; only the newest response is applied, so fast folder
  // switches can never show a folder the user has already left.
  const requestId = useRef(0);

  useEffect(() => {
    if (!connected) {
      setListing(null);
      return;
    }
    const id = ++requestId.current;
    setLoading(true);
    setError("");
    invoke<Listing>("r2_list", { prefix })
      .then((l) => {
        if (id !== requestId.current) return;
        setListing(l);
        // Keep the detail panel in sync with the fresh listing.
        setSelected((cur) => (cur ? l.videos.find((v) => v.key === cur.key) ?? null : null));
      })
      .catch((e) => {
        if (id === requestId.current) setError(String(e));
      })
      .finally(() => {
        if (id === requestId.current) setLoading(false);
      });
  }, [connected, prefix, refreshKey]);

  // Changing folders clears the selection.
  useEffect(() => {
    setSelected(null);
  }, [prefix]);

  const videos = useMemo(() => {
    const all = listing?.videos ?? [];
    const q = query.trim().toLowerCase();
    if (!q) return all;
    return all.filter((v) =>
      [v.name, v.original_title ?? "", v.uploaded_by ?? ""].some((s) => s.toLowerCase().includes(q)),
    );
  }, [listing, query]);

  // ----- draggable splitters -----
  function startDrag(which: "tree" | "detail") {
    return (e: ReactPointerEvent<HTMLDivElement>) => {
      e.preventDefault();
      const startX = e.clientX;
      const start = which === "tree" ? layout.tree : layout.detail;
      let latest = start;
      document.body.classList.add("resizing");

      const move = (ev: PointerEvent) => {
        const dx = ev.clientX - startX;
        latest =
          which === "tree"
            ? clamp(start + dx, TREE_MIN, maxTree(layout.detail))
            : clamp(start - dx, DETAIL_MIN, maxDetail(layout.tree));
        setLayout((prev) => (which === "tree" ? { ...prev, tree: latest } : { ...prev, detail: latest }));
      };
      const up = () => {
        window.removeEventListener("pointermove", move);
        window.removeEventListener("pointerup", up);
        document.body.classList.remove("resizing");
        setLayout((prev) => {
          saveLayout(prev);
          return prev;
        });
      };
      window.addEventListener("pointermove", move);
      window.addEventListener("pointerup", up);
    };
  }

  // Clamp again at render time, in case the window was resized since the width was saved.
  const detailPx = Math.min(layout.detail, maxDetail(layout.tree));
  const columns = `${layout.tree}px ${SPLITTER_W}px minmax(${LIST_MIN}px, 1fr) ${SPLITTER_W}px ${detailPx}px`;

  return (
    <div className="browse">
      <div className="toolbar">
        <div className="crumbs">
          {crumbs(prefix).map((c, i, arr) => (
            <span key={c.prefix}>
              <button className="crumb" onClick={() => onPrefixChange(c.prefix)} disabled={i === arr.length - 1}>
                {c.label}
              </button>
              {i < arr.length - 1 && <span className="sep">/</span>}
            </span>
          ))}
        </div>
        <input
          className="search"
          value={query}
          onChange={(e) => setQuery(e.currentTarget.value)}
          placeholder="搜索文件名、标题或上传者"
          disabled={!connected}
        />
      </div>

      <div className="browse-body" style={{ gridTemplateColumns: columns }}>
        <aside className="pane tree-pane">
          <FolderTree connected={connected} selected={prefix} refreshKey={refreshKey} onSelect={onPrefixChange} />
        </aside>

        <div className="splitter" onPointerDown={startDrag("tree")} role="separator" aria-orientation="vertical" />

        <section className="pane list-pane">
          {loading && (
            <div className="loading-bar">
              <span className="spinner" /> 正在加载 {prefix === "" ? "根目录" : prefix}…
            </div>
          )}
          {error && <div className="banner error">{error}</div>}
          {!connected && <div className="empty">尚未连接存储桶，请先到“设置”页面完成连接。</div>}
          {connected && !listing && loading && <div className="empty">正在读取…</div>}
          {connected && listing && videos.length === 0 && !loading && (
            <div className="empty">{query ? "没有符合搜索条件的视频" : "这个文件夹里还没有视频"}</div>
          )}
          {connected && videos.length > 0 && (
            <table className={loading ? "stale" : ""}>
              <thead>
                <tr>
                  <th>文件名</th>
                  <th>原始标题</th>
                  <th>上传者</th>
                  <th>上传时间</th>
                  <th>时长</th>
                  <th>大小</th>
                </tr>
              </thead>
              <tbody>
                {videos.map((v) => (
                  <tr key={v.key} className={selected?.key === v.key ? "selected" : ""} onClick={() => setSelected(v)}>
                    <td className="mono">{v.name}</td>
                    <td className="wrap">{v.original_title ?? "—"}</td>
                    <td>{v.uploaded_by ?? "—"}</td>
                    <td>{formatTime(v.uploaded_at)}</td>
                    <td>{formatDuration(v.duration)}</td>
                    <td>{formatBytes(v.size)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </section>

        <div className="splitter" onPointerDown={startDrag("detail")} role="separator" aria-orientation="vertical" />

        <aside className="pane detail-pane">
          <DetailPanel video={selected} />
        </aside>
      </div>
    </div>
  );
}

function DetailPanel({ video }: { video: VideoEntry | null }) {
  const [copied, setCopied] = useState(false);

  if (!video) {
    return <div className="empty">选择一个视频查看详情、复制链接或播放。</div>;
  }

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      /* clipboard unavailable */
    }
  }

  return (
    <div className="detail">
      <h3 className="detail-title">{video.original_title ?? video.name}</h3>

      {video.public_url ? (
        <video key={video.key} className="player" controls preload="metadata" src={video.public_url} />
      ) : (
        <div className="player-empty">未设置公开访问地址，无法播放。请在“设置”里填写。</div>
      )}

      <dl className="facts">
        <dt>文件名</dt>
        <dd className="mono">{video.name}</dd>
        <dt>上传者</dt>
        <dd>{video.uploaded_by ?? "—"}</dd>
        <dt>上传时间</dt>
        <dd>{formatTime(video.uploaded_at)}</dd>
        <dt>时长</dt>
        <dd>{formatDuration(video.duration)}</dd>
        <dt>大小</dt>
        <dd>{formatBytes(video.size)}</dd>
        <dt>对象路径</dt>
        <dd className="mono wrap">{video.key}</dd>
      </dl>

      {video.public_url && (
        <div className="link-block">
          <div className="link-label">公开链接</div>
          <input readOnly value={video.public_url} onFocus={(e) => e.currentTarget.select()} />
          <button onClick={() => copy(video.public_url!)}>{copied ? "已复制" : "复制链接"}</button>
        </div>
      )}
    </div>
  );
}
