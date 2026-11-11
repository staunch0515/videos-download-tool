import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { formatBytes, formatDuration, formatTime } from "../format";
import type { Listing, VideoEntry } from "../types";
import type { PointerEvent as ReactPointerEvent } from "react";

const COL_KEY = "list-cols.v1";
const COL_MIN = 60;
const COL_DEFAULT: Record<SortKey, number> = {
  name: 200,
  title: 260,
  uploader: 120,
  language: 110,
  orientation: 110,
  time: 160,
  dur: 90,
  size: 100,
};

function loadColWidths(): Record<SortKey, number> {
  try {
    const raw = localStorage.getItem(COL_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<Record<SortKey, number>>;
      const out = { ...COL_DEFAULT };
      for (const k of Object.keys(COL_DEFAULT) as SortKey[]) {
        const n = parsed[k];
        if (typeof n === "number" && n >= COL_MIN) out[k] = n;
      }
      return out;
    }
  } catch {
    /* ignore unreadable storage */
  }
  return { ...COL_DEFAULT };
}

function saveColWidths(w: Record<SortKey, number>) {
  try {
    localStorage.setItem(COL_KEY, JSON.stringify(w));
  } catch {
    /* storage unavailable */
  }
}

type SortKey = "name" | "title" | "uploader" | "language" | "orientation" | "time" | "dur" | "size";
type SortDir = "asc" | "desc";

const COLUMNS: { key: SortKey; label: string }[] = [
  { key: "name", label: "File name" },
  { key: "title", label: "Title" },
  { key: "uploader", label: "Uploader" },
  { key: "language", label: "Language" },
  { key: "orientation", label: "Orientation" },
  { key: "time", label: "Uploaded" },
  { key: "dur", label: "Duration" },
  { key: "size", label: "Size" },
];

/** Stored values are "landscape" / "portrait"; shown as Landscape / Portrait. */
export function orientationLabel(value: string): string {
  return value === "portrait" ? "Portrait" : "Landscape";
}

function sortValue(v: VideoEntry, key: SortKey): string | number {
  switch (key) {
    case "name":
      return v.name;
    case "title":
      return v.original_title ?? "";
    case "uploader":
      return v.uploaded_by ?? "";
    case "language":
      return v.language ?? "";
    case "orientation":
      return v.orientation ?? "";
    case "time":
      return v.uploaded_at ?? "";
    case "dur":
      return v.duration ?? -1;
    case "size":
      return v.size;
  }
}

type Props = {
  connected: boolean;
  prefix: string;
  refreshKey: number;
  query: string;
  selected: VideoEntry | null;
  onSelect: (video: VideoEntry | null) => void;
  onCountChange: (n: number | null) => void;
};

/** File table for the current folder. The selected row drives the player strip. */
export function BrowsePage({ connected, prefix, refreshKey, query, selected, onSelect, onCountChange }: Props) {
  const [listing, setListing] = useState<Listing | null>(null);
  const [loading, setLoading] = useState(false);

  // The total goes into the "列表" tab label.
  useEffect(() => {
    onCountChange(listing ? listing.videos.length : null);
  }, [listing, onCountChange]);
  const [error, setError] = useState("");
  // Each request gets a number; only the newest response is applied.
  const requestId = useRef(0);
  const selectedRef = useRef(selected);
  selectedRef.current = selected;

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
        // Keep the player in sync with the fresh listing.
        const cur = selectedRef.current;
        onSelect(cur ? l.videos.find((v) => v.key === cur.key) ?? null : null);
      })
      .catch((e) => {
        if (id === requestId.current) setError(String(e));
      })
      .finally(() => {
        if (id === requestId.current) setLoading(false);
      });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connected, prefix, refreshKey]);

  // Changing folders clears the selection.
  useEffect(() => {
    onSelect(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [prefix]);

  // Column sort: click a header to sort ascending, click again for descending, a third time to clear.
  const [sortKey, setSortKey] = useState<SortKey | null>(null);
  const [sortDir, setSortDir] = useState<SortDir>("asc");

  function clickHeader(key: SortKey) {
    if (sortKey !== key) {
      setSortKey(key);
      setSortDir("asc");
    } else if (sortDir === "asc") {
      setSortDir("desc");
    } else {
      setSortKey(null);
    }
  }

  // Column widths: drag a header's right edge to resize; widths are remembered.
  const [colW, setColW] = useState<Record<SortKey, number>>(loadColWidths);

  function startColDrag(key: SortKey) {
    return (e: ReactPointerEvent<HTMLSpanElement>) => {
      e.preventDefault();
      e.stopPropagation();
      const startX = e.clientX;
      const start = colW[key];
      let latest = start;
      document.body.classList.add("resizing");
      const move = (ev: PointerEvent) => {
        latest = Math.max(COL_MIN, start + (ev.clientX - startX));
        setColW((prev) => ({ ...prev, [key]: latest }));
      };
      const up = () => {
        window.removeEventListener("pointermove", move);
        window.removeEventListener("pointerup", up);
        document.body.classList.remove("resizing");
        setColW((prev) => {
          saveColWidths(prev);
          return prev;
        });
      };
      window.addEventListener("pointermove", move);
      window.addEventListener("pointerup", up);
    };
  }

  // Columns keep their relative widths and always fill the table width.
  const tableWidth = COLUMNS.reduce((sum, c) => sum + colW[c.key], 0);

  const videos = useMemo(() => {
    const all = listing?.videos ?? [];
    const q = query.trim().toLowerCase();
    const filtered = q
      ? all.filter((v) => [v.name, v.original_title ?? "", v.uploaded_by ?? ""].some((s) => s.toLowerCase().includes(q)))
      : all;
    if (!sortKey) return filtered;
    const sign = sortDir === "asc" ? 1 : -1;
    return [...filtered].sort((a, b) => {
      const x = sortValue(a, sortKey);
      const y = sortValue(b, sortKey);
      if (typeof x === "number" && typeof y === "number") return (x - y) * sign;
      return String(x).localeCompare(String(y), "zh-CN", { numeric: true }) * sign;
    });
  }, [listing, query, sortKey, sortDir]);

  return (
    <div className="list-area">
      {connected && listing && query.trim() && (
        <div className="list-count">Matches: {videos.length} video(s)</div>
      )}
      {loading && <div className="loading-bar">Loading…</div>}
      {error && <div className="banner error">{error}</div>}
      {!connected && <div className="empty">Not connected. Finish the connection in Settings.</div>}
      {connected && !listing && loading && <div className="empty">Reading…</div>}
      {connected && listing && videos.length === 0 && !loading && (
        <div className="empty">{query ? "No videos match the search" : "No videos in this folder yet"}</div>
      )}
      {connected && videos.length > 0 && (
        <table className={loading ? "stale" : ""} style={{ width: "100%", tableLayout: "fixed" }}>
          <colgroup>
            {COLUMNS.map((c) => (
              <col key={c.key} style={{ width: `${(colW[c.key] / tableWidth) * 100}%` }} />
            ))}
          </colgroup>
          <thead>
            <tr>
              {COLUMNS.map((c) => (
                <th
                  key={c.key}
                  className="sortable"
                  onClick={() => clickHeader(c.key)}
                  aria-sort={sortKey === c.key ? (sortDir === "asc" ? "ascending" : "descending") : "none"}
                >
                  {c.label}
                  {sortKey === c.key ? (sortDir === "asc" ? " ▲" : " ▼") : ""}
                  <span
                    className="col-resizer"
                    onPointerDown={startColDrag(c.key)}
                    onClick={(e) => e.stopPropagation()}
                    role="separator"
                    aria-orientation="vertical"
                  />
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {videos.map((v) => (
              <tr key={v.key} className={selected?.key === v.key ? "selected" : ""} onClick={() => onSelect(v)}>
                <td className="mono">{v.name}</td>
                <td className="wrap">{v.original_title ?? "—"}</td>
                <td>{v.uploaded_by ?? "—"}</td>
                <td>{v.language ?? "—"}</td>
                <td>{v.orientation ? orientationLabel(v.orientation) : "—"}</td>
                <td>{formatTime(v.uploaded_at)}</td>
                <td>{formatDuration(v.duration)}</td>
                <td>{formatBytes(v.size)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
