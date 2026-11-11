import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type Props = {
  connected: boolean;
  selected: string;
  refreshKey: number;
  onSelect: (prefix: string) => void;
};

function folderName(prefix: string): string {
  return prefix.replace(/\/$/, "").split("/").pop() ?? prefix;
}

/**
 * Lazily loaded folder tree for the R2 bucket. Prefixes end with "/"; the root is "".
 * Clicking a folder selects it immediately and expands it; the arrow only toggles.
 */
export function FolderTree({ connected, selected, refreshKey, onSelect }: Props) {
  const [children, setChildren] = useState<Record<string, string[]>>({});
  const [expanded, setExpanded] = useState<Record<string, boolean>>({ "": true });
  const [loading, setLoading] = useState<Record<string, boolean>>({});
  const [error, setError] = useState("");
  // Latest expanded set, read inside async callbacks without stale closures.
  const expandedRef = useRef(expanded);
  expandedRef.current = expanded;

  async function load(prefix: string) {
    setLoading((prev) => ({ ...prev, [prefix]: true }));
    try {
      const folders = await invoke<string[]>("r2_list_folders", { prefix });
      setChildren((prev) => ({ ...prev, [prefix]: folders }));
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading((prev) => ({ ...prev, [prefix]: false }));
    }
  }

  // Reload the root and every folder that is currently expanded.
  useEffect(() => {
    if (!connected) {
      setChildren({});
      return;
    }
    Object.keys(expandedRef.current)
      .filter((p) => expandedRef.current[p])
      .forEach((p) => load(p));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connected, refreshKey]);

  function expand(prefix: string) {
    setExpanded((prev) => ({ ...prev, [prefix]: true }));
    if (children[prefix] === undefined && !loading[prefix]) load(prefix);
  }

  function toggle(prefix: string) {
    if (expanded[prefix]) {
      setExpanded((prev) => ({ ...prev, [prefix]: false }));
    } else {
      expand(prefix);
    }
  }

  function select(prefix: string) {
    onSelect(prefix);
    if (!expanded[prefix]) expand(prefix);
  }

  function renderNode(prefix: string, depth: number) {
    const isOpen = !!expanded[prefix];
    const kids = children[prefix] ?? [];
    const isLoading = !!loading[prefix];
    return (
      <div key={prefix || "__root__"}>
        <div
          className={`node${selected === prefix ? " active" : ""}`}
          style={{ paddingLeft: 6 + depth * 14 }}
          onClick={() => select(prefix)}
        >
          <button
            className="twisty"
            onClick={(e) => {
              e.stopPropagation();
              toggle(prefix);
            }}
            aria-label="Expand or collapse"
          >
            {isOpen ? "▾" : "▸"}
          </button>
          <span className="node-name">{prefix === "" ? "root" : folderName(prefix)}</span>
          {isLoading && <span className="spinner" aria-label="Loading" />}
        </div>
        {isOpen && kids.map((k) => renderNode(k, depth + 1))}
      </div>
    );
  }

  if (!connected) {
    return <div className="tree-empty">Not connected</div>;
  }

  return (
    <div className="tree">
      {error && <div className="banner error">{error}</div>}
      {renderNode("", 0)}
    </div>
  );
}
