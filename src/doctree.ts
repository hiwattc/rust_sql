// Folder tree of reports / artifacts: nested folders (empty ones too), drag & drop to move items
// and folders and to change their order, folder menus (new subfolder, rename, delete).
import { api, type TreeKind, type TreeMeta } from "./ipc";
import { confirmSimple, promptText } from "./dialogs";
import { errText, h, icon, showMenu, toast, type MenuItem } from "./util";

export interface TreeItem {
  id: string;
  name: string;
  folder: string;
  tip: string;
  icon: "report" | "artifact";
  badge?: string;
  badgeTip?: string;
}

export interface DocTreeOpts {
  kind: TreeKind;
  /** "리포트" / "아티팩트" */
  label: string;
  items: TreeItem[];
  meta: TreeMeta;
  activeId: string | null;
  search: string;
  closedKey: string;
  onOpen: (id: string) => void;
  itemMenu: (id: string) => MenuItem[];
  onNew: (folder: string) => void;
  /** Reloads list + tree and repaints. */
  reload: () => Promise<void>;
}

type Drag = { type: "item"; id: string } | { type: "folder"; path: string };
let dragging: Drag | null = null;

const parentOf = (p: string) => (p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "");
const baseName = (p: string) => p.slice(p.lastIndexOf("/") + 1);
const under = (p: string, root: string) => p === root || p.startsWith(root + "/");

function closedSet(key: string) {
  return new Set<string>(JSON.parse(localStorage.getItem(key) || "[]"));
}

export async function newFolder(kind: TreeKind, parent: string, reload: () => Promise<void>) {
  const name = await promptText(parent ? `새 하위 폴더 (${parent} 안)` : "새 폴더", "폴더 이름", "");
  if (!name?.trim()) return;
  if (name.includes("/")) return toast("폴더 이름에는 /를 쓸 수 없습니다.", "warn");
  try {
    await api.treeFolderCreate(kind, parent ? `${parent}/${name.trim()}` : name.trim());
    await reload();
  } catch (e) {
    toast(errText(e), "error");
  }
}

export function renderDocTree(box: HTMLElement, o: DocTreeOpts) {
  box.replaceChildren();
  const closed = closedSet(o.closedKey);
  const q = o.search.trim().toLowerCase();
  const match = (it: TreeItem) => !q || `${it.name} ${it.folder}`.toLowerCase().includes(q);
  const shown = o.items.filter(match);
  // Folders: the tree's own list plus any an item uses.
  const folders = [...o.meta.folders];
  for (const it of o.items) {
    let p = "";
    for (const part of it.folder.split("/").filter(Boolean)) {
      p = p ? `${p}/${part}` : part;
      if (!folders.includes(p)) folders.push(p);
    }
  }
  const orderIdx = new Map(o.meta.order.map((id, i) => [id, i]));
  const itemsOf = (f: string) =>
    shown
      .filter((it) => it.folder === f)
      .sort((a, b) => (orderIdx.get(a.id) ?? 1e9) - (orderIdx.get(b.id) ?? 1e9) || a.name.localeCompare(b.name, "ko"));
  const childFolders = (p: string) => folders.filter((f) => parentOf(f) === p);
  const hasMatch = (f: string) => shown.some((it) => under(it.folder, f));

  const saveClosed = () => localStorage.setItem(o.closedKey, JSON.stringify([...closed]));
  const act = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
      await o.reload();
    } catch (e) {
      toast(errText(e), "error");
    }
  };

  function folderMenu(path: string): MenuItem[] {
    return [
      { label: `이 폴더에 새 ${o.label}`, action: () => o.onNew(path) },
      { label: "새 하위 폴더…", action: () => newFolder(o.kind, path, o.reload) },
      { label: "이름 바꾸기…", action: async () => {
        const name = await promptText("폴더 이름 바꾸기", "새 이름", baseName(path));
        if (!name?.trim() || name.trim() === baseName(path)) return;
        const was = closed.has(path);
        await act(() => api.treeFolderRename(o.kind, path, name.trim()));
        if (was) {
          closed.delete(path);
          closed.add(parentOf(path) ? `${parentOf(path)}/${name.trim()}` : name.trim());
          saveClosed();
        }
      } },
      { label: "최상위로 옮기기", disabled: !parentOf(path), action: () => act(() => api.treeMoveFolder(o.kind, path, "", null)) },
      { sep: true, label: "" },
      { label: "폴더 삭제…", danger: true, action: async () => {
        const n = o.items.filter((it) => under(it.folder, path)).length;
        const msg = n ? `'${path}' 폴더를 지웁니다. 안에 있는 ${o.label} ${n}개와 하위 폴더는 한 단계 위(${parentOf(path) || "최상위"})로 옮겨집니다.` : `빈 폴더 '${path}'을(를) 지울까요?`;
        if (await confirmSimple("폴더 삭제", msg, "삭제", true)) await act(() => api.treeFolderDelete(o.kind, path));
      } },
    ];
  }

  // ---- drag & drop ----
  type Zone = "before" | "after" | "into";
  const clearMarks = () => box.querySelectorAll(".drop-before,.drop-after,.drop-into").forEach((e) => e.classList.remove("drop-before", "drop-after", "drop-into"));
  function zoneOf(e: DragEvent, row: HTMLElement, isFolder: boolean): Zone {
    const r = row.getBoundingClientRect();
    const y = (e.clientY - r.top) / r.height;
    if (!isFolder) return y < 0.5 ? "before" : "after";
    if (dragging?.type === "item") return "into";
    return y < 0.25 ? "before" : y > 0.75 ? "after" : "into";
  }
  function allowed(d: Drag | null, target: { folder?: string; item?: TreeItem }, zone: Zone): boolean {
    if (!d) return false;
    if (d.type === "item") return !(target.item && target.item.id === d.id);
    const src = d.path;
    const dest = target.folder !== undefined ? (zone === "into" ? target.folder : parentOf(target.folder)) : target.item!.folder;
    if (target.folder !== undefined && target.folder === src) return false;
    return !under(dest, src);
  }
  async function drop(target: { folder?: string; item?: TreeItem }, zone: Zone) {
    const d = dragging;
    dragging = null;
    clearMarks();
    if (!d || !allowed(d, target, zone)) return;
    if (d.type === "item") {
      if (target.folder !== undefined) return act(() => api.treeMoveItems(o.kind, [d.id], target.folder!, null));
      const it = target.item!;
      let before: string | null = it.id;
      if (zone === "after") {
        const sibs = itemsOf(it.folder).filter((x) => x.id !== d.id);
        before = sibs[sibs.findIndex((x) => x.id === it.id) + 1]?.id ?? null;
      }
      return act(() => api.treeMoveItems(o.kind, [d.id], it.folder, before));
    }
    // A folder.
    if (target.item) return act(() => api.treeMoveFolder(o.kind, d.path, target.item!.folder, null));
    const f = target.folder!;
    if (zone === "into") return act(() => api.treeMoveFolder(o.kind, d.path, f, null));
    const parent = parentOf(f);
    let before: string | null = f;
    if (zone === "after") {
      const sibs = childFolders(parent).filter((x) => x !== d.path);
      before = sibs[sibs.indexOf(f) + 1] ?? null;
    }
    // Same parent → its name stays: `before` is a path under that parent.
    return act(() => api.treeMoveFolder(o.kind, d.path, parent, before));
  }
  function dnd(row: HTMLElement, self: Drag, target: { folder?: string; item?: TreeItem }) {
    row.draggable = true;
    row.addEventListener("dragstart", (e) => {
      dragging = self;
      e.dataTransfer?.setData("text/plain", self.type === "item" ? self.id : self.path);
      if (e.dataTransfer) e.dataTransfer.effectAllowed = "move";
      row.classList.add("dragging");
    });
    row.addEventListener("dragend", () => {
      dragging = null;
      row.classList.remove("dragging");
      clearMarks();
    });
    row.addEventListener("dragover", (e) => {
      if (!dragging) return;
      const zone = zoneOf(e, row, target.folder !== undefined);
      if (!allowed(dragging, target, zone)) return;
      e.preventDefault();
      e.stopPropagation();
      clearMarks();
      row.classList.add(`drop-${zone}`);
    });
    row.addEventListener("dragleave", () => row.classList.remove("drop-before", "drop-after", "drop-into"));
    row.addEventListener("drop", (e) => {
      e.preventDefault();
      e.stopPropagation();
      void drop(target, zoneOf(e, row, target.folder !== undefined));
    });
  }

  // ---- rows ----
  const pad = (depth: number) => `padding-left:${8 + depth * 14}px`;
  function itemRow(it: TreeItem, depth: number) {
    const row = h(
      "div",
      {
        class: `dt-row dt-item${o.activeId === it.id ? " on" : ""}`,
        style: pad(depth),
        title: it.tip,
        onclick: () => o.onOpen(it.id),
        oncontextmenu: (e: MouseEvent) => {
          e.preventDefault();
          showMenu(e.clientX, e.clientY, o.itemMenu(it.id));
        },
      },
      h("span", { class: "chev none" }),
      icon(it.icon),
      h("span", { class: "dt-name" }, q && it.folder ? h("small", { class: "muted" }, `${it.folder} / `) : null, it.name),
      it.badge ? h("small", { class: "rpt-ai", title: it.badgeTip ?? "" }, it.badge) : null,
    );
    dnd(row, { type: "item", id: it.id }, { item: it });
    return row;
  }
  function folderRows(path: string, depth: number): HTMLElement[] {
    if (q && !hasMatch(path)) return [];
    const isClosed = !q && closed.has(path);
    const count = o.items.filter((it) => under(it.folder, path)).length;
    const row = h(
      "div",
      {
        class: "dt-row dt-folder",
        style: pad(depth),
        title: path,
        onclick: () => {
          if (closed.has(path)) closed.delete(path);
          else closed.add(path);
          saveClosed();
          renderDocTree(box, o);
        },
        oncontextmenu: (e: MouseEvent) => {
          e.preventDefault();
          showMenu(e.clientX, e.clientY, folderMenu(path));
        },
      },
      h("span", { class: `chev${isClosed ? "" : " open"}` }, icon("chev", "ic-chev")),
      icon("folder"),
      h("span", { class: "dt-name" }, baseName(path)),
      h("small", { class: "muted" }, String(count)),
    );
    dnd(row, { type: "folder", path }, { folder: path });
    const out: HTMLElement[] = [row];
    if (!isClosed) {
      for (const c of childFolders(path)) out.push(...folderRows(c, depth + 1));
      for (const it of itemsOf(path)) out.push(itemRow(it, depth + 1));
    }
    return out;
  }

  for (const f of childFolders("")) box.append(...folderRows(f, 0));
  for (const it of itemsOf("")) box.append(itemRow(it, 0));
  if (q && !shown.length) box.append(h("div", { class: "dt-empty muted" }, "찾는 항목이 없습니다."));
  // Empty space: drop to the top level; right click for a new folder.
  const tail = h("div", { class: "dt-tail" });
  box.append(tail);
  const rootDrop = (e: DragEvent) => {
    if (!dragging) return;
    e.preventDefault();
    clearMarks();
    tail.classList.add("drop-into");
  };
  tail.addEventListener("dragover", rootDrop);
  tail.addEventListener("dragleave", () => tail.classList.remove("drop-into"));
  tail.addEventListener("drop", (e) => {
    e.preventDefault();
    const d = dragging;
    dragging = null;
    clearMarks();
    if (!d) return;
    if (d.type === "item") void act(() => api.treeMoveItems(o.kind, [d.id], "", null));
    else if (parentOf(d.path)) void act(() => api.treeMoveFolder(o.kind, d.path, "", null));
  });
  tail.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    showMenu(e.clientX, e.clientY, [
      { label: `새 ${o.label}`, action: () => o.onNew("") },
      { label: "새 폴더…", action: () => newFolder(o.kind, "", o.reload) },
    ]);
  });
}
