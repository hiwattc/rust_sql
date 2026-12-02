// App-wide state and a tiny event bus.
import { api, type ConnConfig, type OpenInfo, type Settings } from "./ipc";

type Handler = (data?: unknown) => void;
const bus = new Map<string, Set<Handler>>();

export function on(evt: string, fn: Handler) {
  if (!bus.has(evt)) bus.set(evt, new Set());
  bus.get(evt)!.add(fn);
  return () => bus.get(evt)!.delete(fn);
}

export function emit(evt: string, data?: unknown) {
  bus.get(evt)?.forEach((f) => {
    try {
      f(data);
    } catch (e) {
      console.error(evt, e);
    }
  });
}

export const state = {
  settings: null as unknown as Settings,
  conns: [] as ConnConfig[],
  /** Every folder path ("a", "a/b", …), empty ones included. */
  folders: [] as string[],
  open: new Map<string, OpenInfo>(),
  os: "macos",
  configDir: "",
};

export function conn(id: string | null | undefined): ConnConfig | undefined {
  return id ? state.conns.find((c) => c.id === id) : undefined;
}

export async function reloadConns() {
  [state.conns, state.folders] = await Promise.all([api.connList(), api.folderList()]);
  emit("conns");
}

export async function reloadOpen() {
  const list = await api.connOpenList();
  // The user's own connections only (not the agent's mcp:, monitor's mon:, reports' rpt:).
  state.open = new Map(list.filter((o) => !o.key.includes(":")).map((o) => [o.key, o]));
  emit("open");
}

export function setOpen(o: OpenInfo) {
  state.open.set(o.key, o);
  emit("open");
}

export function clearOpen(id: string) {
  state.open.delete(id);
  emit("open");
}

export async function saveSettings(patch: Partial<Settings>) {
  state.settings = { ...state.settings, ...patch };
  await api.settingsSave(state.settings);
  emit("settings");
}

export function newConn(): ConnConfig {
  return {
    id: "",
    name: "",
    kind: "mysql",
    host: "localhost",
    port: 3306,
    database: "",
    user: "",
    url: "",
    oracleSid: false,
    props: {},
    env: "dev",
    readOnly: false,
    autoCommit: true,
    folder: "",
    color: "",
    savePassword: true,
    initSql: "",
    mcpAllowed: true,
    favorite: false,
  };
}
