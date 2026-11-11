export type Quality = { selector: string; label: string };

export type VideoInfo = {
  id: string;
  title: string;
  uploader: string | null;
  duration: number | null;
  thumbnail: string | null;
  qualities: Quality[];
};

export type ToolStatus = { ytdlp: string | null; ffmpeg: string | null };

export type GatewayConfig = { gateway_url: string; public_base_url: string; name: string };

export type R2Connection = { config: GatewayConfig; has_token: boolean };

export type VideoEntry = {
  key: string;
  name: string;
  size: number;
  uploaded_at: string | null;
  original_title: string | null;
  uploaded_by: string | null;
  language: string | null;
  description: string | null;
  orientation: string | null;
  duration: number | null;
  public_url: string | null;
};

export type Listing = { folders: string[]; videos: VideoEntry[] };

export type DownloadEvent =
  | { kind: "progress"; id: string; percent: number | null; speed: string | null; eta: string | null }
  | { kind: "uploading"; id: string }
  | { kind: "done"; id: string; path: string | null }
  | { kind: "failed"; id: string; message: string }
  | { kind: "cancelled"; id: string };

export type TaskStatus = "downloading" | "uploading" | "done" | "failed" | "cancelled";

export type Task = {
  id: string;
  title: string;
  /** Video link for download tasks; used to block duplicate submissions. */
  source?: string;
  status: TaskStatus;
  percent: number;
  speed?: string;
  eta?: string;
  url?: string | null;
  message?: string;
};

export type PageId = "browse" | "download" | "upload" | "tasks" | "settings";
