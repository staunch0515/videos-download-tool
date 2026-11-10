import type { PageId } from "../types";

type Props = {
  page: PageId;
  onNavigate: (page: PageId) => void;
  activeTasks: number;
  connected: boolean;
  bucket: string;
};

const ITEMS: { id: PageId; label: string }[] = [
  { id: "browse", label: "浏览" },
  { id: "download", label: "下载链接" },
  { id: "upload", label: "上传本地视频" },
  { id: "tasks", label: "任务" },
  { id: "settings", label: "设置" },
];

export function Sidebar({ page, onNavigate, activeTasks, connected, bucket }: Props) {
  return (
    <nav className="sidebar">
      <div className="brand">视频存储</div>
      <ul className="nav">
        {ITEMS.map((item) => (
          <li key={item.id}>
            <button
              className={`nav-item${page === item.id ? " active" : ""}`}
              onClick={() => onNavigate(item.id)}
            >
              <span>{item.label}</span>
              {item.id === "tasks" && activeTasks > 0 && <span className="badge">{activeTasks}</span>}
            </button>
          </li>
        ))}
      </ul>
      <div className="sidebar-foot">
        <div className="conn">
          <span className={`dot${connected ? " ok" : ""}`} />
          {connected ? "已连接" : "未连接"}
        </div>
        {bucket && <div className="bucket" title={bucket}>{bucket}</div>}
      </div>
    </nav>
  );
}
