//! Folder tree of reports / artifacts: the folder paths (empty ones too) and the display order of
//! folders and items, kept in `<store>/_tree.meta`. Items carry their own folder path; moving or
//! renaming a folder rewrites the items inside it.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::AppError;
use crate::store::norm_folder;

/// A store whose items live in folders (reports, artifacts).
pub trait FolderItems {
    fn dir(&self) -> &Path;
    /// (id, folder) of every item.
    fn items(&self) -> Vec<(String, String)>;
    /// Moves one item (no new version: organizing is not editing).
    fn set_folder(&self, id: &str, folder: &str) -> Result<(), AppError>;
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TreeMeta {
    /// Every folder path; siblings are shown in this order.
    pub folders: Vec<String>,
    /// Item ids; items of a folder are shown in this order (others after, by name).
    pub order: Vec<String>,
}

static LOCK: Mutex<()> = Mutex::new(());

fn meta_path(dir: &Path) -> PathBuf {
    dir.join("_tree.meta")
}

fn bad(msg: &str) -> AppError {
    AppError::new(msg.to_string(), msg.to_string())
}

/// "a/b/c" → ["a", "a/b", "a/b/c"].
fn with_ancestors(path: &str) -> Vec<String> {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    (1..=parts.len()).map(|n| parts[..n].join("/")).collect()
}

fn parent_of(path: &str) -> String {
    path.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default()
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() { name.to_string() } else { format!("{parent}/{name}") }
}

fn under(path: &str, root: &str) -> bool {
    path == root || path.starts_with(&format!("{root}/"))
}

fn rebase(path: &str, from: &str, to: &str) -> String {
    if path == from { to.to_string() } else { format!("{to}{}", &path[from.len()..]) }
}

fn read(dir: &Path) -> TreeMeta {
    std::fs::read_to_string(meta_path(dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn write(dir: &Path, m: &TreeMeta) -> Result<(), AppError> {
    std::fs::create_dir_all(dir).map_err(|e| AppError::new("폴더를 만들지 못했습니다.", e))?;
    let text = serde_json::to_string_pretty(m).map_err(|e| AppError::new("트리를 저장하지 못했습니다.", e))?;
    let tmp = meta_path(dir).with_extension("tmp");
    std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, meta_path(dir))).map_err(|e| AppError::new("트리 파일을 쓰지 못했습니다.", e))
}

/// The meta with every folder an item uses (and its parents), without ids that are gone.
fn normalized(store: &dyn FolderItems) -> TreeMeta {
    let mut m = read(store.dir());
    let items = store.items();
    let mut folders: Vec<String> = Vec::new();
    let add = |p: &str, folders: &mut Vec<String>| {
        for a in with_ancestors(p) {
            if !folders.contains(&a) {
                folders.push(a);
            }
        }
    };
    for f in std::mem::take(&mut m.folders) {
        add(&norm_folder(&f), &mut folders);
    }
    let mut used: Vec<&str> = items.iter().map(|(_, f)| f.as_str()).filter(|f| !f.is_empty()).collect();
    used.sort();
    for f in used {
        add(f, &mut folders);
    }
    m.folders = folders;
    m.order.retain(|id| items.iter().any(|(i, _)| i == id));
    m
}

pub fn get(store: &dyn FolderItems) -> TreeMeta {
    let _g = LOCK.lock().unwrap();
    normalized(store)
}

pub fn create_folder(store: &dyn FolderItems, path: &str) -> Result<String, AppError> {
    let _g = LOCK.lock().unwrap();
    let path = norm_folder(path);
    if path.is_empty() {
        return Err(bad("폴더 이름을 입력하세요."));
    }
    let mut m = normalized(store);
    if m.folders.contains(&path) {
        return Err(bad("같은 이름의 폴더가 이미 있습니다."));
    }
    for a in with_ancestors(&path) {
        if !m.folders.contains(&a) {
            m.folders.push(a);
        }
    }
    write(store.dir(), &m)?;
    Ok(path)
}

/// Moves the items under `from` to the same place under `to`.
fn relocate(store: &dyn FolderItems, from: &str, to: &str) -> Result<(), AppError> {
    for (id, f) in store.items() {
        if under(&f, from) {
            store.set_folder(&id, &rebase(&f, from, to))?;
        }
    }
    Ok(())
}

pub fn rename_folder(store: &dyn FolderItems, path: &str, name: &str) -> Result<String, AppError> {
    let _g = LOCK.lock().unwrap();
    let name = name.trim();
    if name.is_empty() || name.contains('/') {
        return Err(bad("폴더 이름에는 /를 쓸 수 없습니다."));
    }
    let path = norm_folder(path);
    let to = join(&parent_of(&path), name);
    let mut m = normalized(store);
    if to == path {
        return Ok(to);
    }
    if m.folders.contains(&to) {
        return Err(bad("같은 이름의 폴더가 이미 있습니다."));
    }
    relocate(store, &path, &to)?;
    for f in m.folders.iter_mut() {
        if under(f, &path) {
            *f = rebase(f, &path, &to);
        }
    }
    write(store.dir(), &m)?;
    Ok(to)
}

/// Deletes a folder; what was in it moves up one level (nothing is lost).
pub fn delete_folder(store: &dyn FolderItems, path: &str) -> Result<(), AppError> {
    let _g = LOCK.lock().unwrap();
    let path = norm_folder(path);
    let up = parent_of(&path);
    let mut m = normalized(store);
    for (id, f) in store.items() {
        if under(&f, &path) {
            let rest = f[path.len()..].trim_start_matches('/');
            store.set_folder(&id, &norm_folder(&join(&up, rest)))?;
        }
    }
    let mut out: Vec<String> = Vec::new();
    for f in m.folders.drain(..) {
        if f == path {
            continue;
        }
        let g = if under(&f, &path) { norm_folder(&join(&up, f[path.len()..].trim_start_matches('/'))) } else { f };
        if !g.is_empty() && !out.contains(&g) {
            out.push(g);
        }
    }
    m.folders = out;
    write(store.dir(), &m)
}

/// Moves items into `folder`, placed before `before` (an item id) or at the end.
pub fn move_items(store: &dyn FolderItems, ids: &[String], folder: &str, before: Option<&str>) -> Result<(), AppError> {
    let _g = LOCK.lock().unwrap();
    let folder = norm_folder(folder);
    let mut m = normalized(store);
    let items = store.items();
    for id in ids {
        let cur = items.iter().find(|(i, _)| i == id).ok_or_else(|| bad("옮길 항목을 찾을 수 없습니다."))?;
        if cur.1 != folder {
            store.set_folder(id, &folder)?;
        }
    }
    if !folder.is_empty() {
        for a in with_ancestors(&folder) {
            if !m.folders.contains(&a) {
                m.folders.push(a);
            }
        }
    }
    // Items not yet in the order keep their current (name) order: list them first.
    for (id, _) in &items {
        if !m.order.contains(id) {
            m.order.push(id.clone());
        }
    }
    m.order.retain(|i| !ids.contains(i));
    let at = before.and_then(|b| m.order.iter().position(|i| i == b)).unwrap_or(m.order.len());
    for (k, id) in ids.iter().enumerate() {
        m.order.insert(at + k, id.clone());
    }
    write(store.dir(), &m)
}

/// Moves a folder (with everything in it) under `parent`, placed before the sibling folder
/// `before` or after the last one. Same parent: only the order changes.
pub fn move_folder(store: &dyn FolderItems, path: &str, parent: &str, before: Option<&str>) -> Result<String, AppError> {
    let _g = LOCK.lock().unwrap();
    let path = norm_folder(path);
    let parent = norm_folder(parent);
    if under(&parent, &path) {
        return Err(bad("폴더를 자기 안으로 옮길 수 없습니다."));
    }
    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
    let to = join(&parent, &name);
    let mut m = normalized(store);
    if to != path && m.folders.contains(&to) {
        return Err(bad("옮길 곳에 같은 이름의 폴더가 있습니다."));
    }
    if to != path {
        relocate(store, &path, &to)?;
    }
    // Take the folder and its subfolders out, renamed, and put them back at the new place.
    let block: Vec<String> = m.folders.iter().filter(|f| under(f, &path)).map(|f| rebase(f, &path, &to)).collect();
    m.folders.retain(|f| !under(f, &path));
    for a in with_ancestors(&parent) {
        if !m.folders.contains(&a) {
            m.folders.push(a);
        }
    }
    let at = match before.map(norm_folder).filter(|b| !b.is_empty() && m.folders.contains(b)) {
        Some(b) => m.folders.iter().position(|f| *f == b).unwrap(),
        // After the parent's last descendant (or at the end for the top level).
        None => m.folders.iter().rposition(|f| !parent.is_empty() && under(f, &parent)).map(|i| i + 1).unwrap_or(m.folders.len()),
    };
    for (k, f) in block.into_iter().enumerate() {
        m.folders.insert(at + k, f);
    }
    write(store.dir(), &m)?;
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    struct Mem {
        dir: PathBuf,
        items: Mutex<BTreeMap<String, String>>,
    }

    impl FolderItems for Mem {
        fn dir(&self) -> &Path {
            &self.dir
        }
        fn items(&self) -> Vec<(String, String)> {
            self.items.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        }
        fn set_folder(&self, id: &str, folder: &str) -> Result<(), AppError> {
            self.items.lock().unwrap().insert(id.into(), folder.into());
            Ok(())
        }
    }

    fn mem(items: &[(&str, &str)]) -> Mem {
        let dir = std::env::temp_dir().join(format!("sqltree-tree-{}", crate::store::new_id()));
        Mem { dir, items: Mutex::new(items.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()) }
    }

    #[test]
    fn folders_and_moves() {
        let s = mem(&[("a", "영업/월간"), ("b", "영업"), ("c", "")]);
        assert_eq!(get(&s).folders, vec!["영업", "영업/월간"]);
        create_folder(&s, " 운영 / 빈 폴더 ").unwrap();
        assert!(create_folder(&s, "운영").is_err());
        assert!(get(&s).folders.contains(&"운영/빈 폴더".to_string()));
        // Rename moves the items inside.
        assert_eq!(rename_folder(&s, "영업", "Sales").unwrap(), "Sales");
        assert_eq!(s.items.lock().unwrap()["a"], "Sales/월간");
        assert!(get(&s).folders.contains(&"Sales/월간".to_string()));
        // Move a folder into another one.
        assert_eq!(move_folder(&s, "Sales/월간", "운영", None).unwrap(), "운영/월간");
        assert_eq!(s.items.lock().unwrap()["a"], "운영/월간");
        assert!(move_folder(&s, "운영", "운영/월간", None).is_err());
        // Reorder top-level folders: 운영 before Sales.
        move_folder(&s, "운영", "", Some("Sales")).unwrap();
        let f = get(&s).folders;
        assert!(f.iter().position(|x| x == "운영").unwrap() < f.iter().position(|x| x == "Sales").unwrap(), "{f:?}");
        // Items: move and order.
        move_items(&s, &["c".into()], "Sales", None).unwrap();
        move_items(&s, &["c".into()], "Sales", Some("b")).unwrap();
        let o = get(&s).order;
        assert!(o.iter().position(|x| x == "c").unwrap() < o.iter().position(|x| x == "b").unwrap(), "{o:?}");
        // Delete a folder: what was inside moves up.
        delete_folder(&s, "운영").unwrap();
        assert_eq!(s.items.lock().unwrap()["a"], "월간");
        assert!(!get(&s).folders.iter().any(|f| f.starts_with("운영")));
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}
