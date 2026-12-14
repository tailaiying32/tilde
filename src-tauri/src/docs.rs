//! Markdown files shown as side panel tabs: ones the chat wrote and ones a
//! link opened. The user edits them in the tab, saved as they type, and can
//! start one (`create`). HTML files open as tabs too, shown as live pages
//! (`pages.rs`): looked at, never edited here, named by their `<title>`. A doc in the chat's own folder can be saved to the
//! project, which moves the file into the project's docs folder in the app's
//! home folder (`home.rs`): outside the repo, shared by all the project's
//! chats. The panel's docs menu lists both folders, and renames or deletes
//! (to the Trash) the docs in them. A doc's name in the app is its first
//! heading (`title_of`); a doc the user started is `untitled` until its file
//! takes that heading as its name, once (`name_once`).

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use serde::Serialize;

/// Bigger than any plan or note; stops a stray link from loading a huge file.
const MAX_DOC: u64 = 2 * 1024 * 1024;

/// The panel's documents. Only a file the panel has read may be written, so
/// the window can't be used to write files it never showed.
#[derive(Default)]
pub struct Docs {
    readable: Mutex<HashSet<PathBuf>>,
}

impl Docs {
    /// The text of a doc. A markdown file may then be saved from the panel
    /// (unless it isn't valid UTF-8: saving the shown text would change it);
    /// a page never is.
    pub fn read(&self, path: &Path) -> Result<String, String> {
        let bytes = read_bytes(path)?;
        match String::from_utf8(bytes) {
            Ok(text) => {
                if is_markdown(path) {
                    self.readable.lock().unwrap().insert(path.to_path_buf());
                }
                Ok(text)
            }
            Err(e) => Ok(String::from_utf8_lossy(e.as_bytes()).into_owned()),
        }
    }

    /// Saves the user's edit to a file the panel showed. Only a file that
    /// still exists: one Claude deleted isn't made again by typing. Written
    /// to a side file and moved into place, so a crash never leaves half a
    /// file; the side file gets the file's permissions, and a link is
    /// followed so it stays a link.
    pub fn write(&self, path: &Path, text: &str) -> Result<(), String> {
        if !self.readable.lock().unwrap().contains(path) {
            return Err("This document can't be saved from the panel.".into());
        }
        if text.len() as u64 > MAX_DOC {
            return Err("This document is too long to save (over 2 MB).".into());
        }
        let target = fs::canonicalize(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "That file doesn't exist any more.".to_string(),
            _ => e.to_string(),
        })?;
        let meta = fs::metadata(&target).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("That isn't a file.".into());
        }
        let (Some(folder), Some(name)) = (target.parent(), target.file_name()) else {
            return Err("That isn't a file.".into());
        };
        let tmp = folder.join(format!(".{}.tilde-save", name.to_string_lossy()));
        let saved = fs::write(&tmp, text)
            .and_then(|_| fs::set_permissions(&tmp, meta.permissions()))
            .and_then(|_| fs::rename(&tmp, &target));
        if saved.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        saved.map_err(|e| e.to_string())
    }

    /// Stops a path being saved from the panel: the doc was renamed or deleted.
    pub fn forget(&self, path: &Path) {
        self.readable.lock().unwrap().remove(path);
    }

    pub fn save_image(&self, doc: &Path, src: &str, bytes: &[u8]) -> Result<(), String> {
        if !self.readable.lock().unwrap().contains(doc) || !doc.is_file() {
            return Err("This document can't be saved from the panel.".into());
        }
        let name = src.strip_prefix("assets/").filter(|s| is_paste_name(s)).ok_or("Invalid pasted image name.")?;
        write_asset(doc.parent().ok_or("No document folder.")?, name, bytes)
    }
}

// Only files named by the paste handler travel with a doc. User-written image links stay as written.
fn is_paste_name(name: &str) -> bool {
    let Some((id, ext)) = name.strip_prefix("paste-").and_then(|s| s.split_once('.')) else { return false };
    matches!(ext, "png" | "jpg" | "gif" | "webp" | "svg")
        && uuid::Uuid::try_parse(id).is_ok_and(|uuid| uuid.to_string() == id)
}

fn asset_dir(folder: &Path, create: bool) -> Result<PathBuf, String> {
    let dir = folder.join("assets");
    if create {
        match fs::create_dir(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.to_string()),
            _ => {}
        }
    }
    if !fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Err("The document's assets folder is missing or isn't a directory.".into());
    }
    Ok(dir)
}

fn write_asset(folder: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() as u64 > crate::MAX_IMAGE_FILE {
        return Err("That image is too large.".into());
    }
    let dir = asset_dir(folder, true)?;
    let target = dir.join(name);
    let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    tmp.write_all(bytes).map_err(|e| e.to_string())?;
    match tmp.persist_noclobber(&target) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
            // Moving back, or retrying after a failed doc save: never overwrite a different file.
            if fs::symlink_metadata(&target).is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
                && fs::read(&target).is_ok_and(|b| b == bytes) {
                Ok(())
            } else {
                Err(format!("A different file already exists at {}.", target.display()))
            }
        }
        Err(e) => Err(e.to_string()),
    }
}

fn copy_pasted_images(text: &[u8], source: &Path, to: &Path) -> Result<(), String> {
    let text = String::from_utf8_lossy(text);
    let mut copied = HashSet::new();
    for (i, _) in text.match_indices("(assets/paste-") {
        let rest = &text[i + "(assets/".len()..];
        let name = rest.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '.').next().unwrap_or("");
        if !is_paste_name(name) || !copied.insert(name) { continue; }
        // A pre-existing doc can quote a link or have a broken one. Moving it doesn't fix it.
        if !source.join("assets").join(name).try_exists().map_err(|e| e.to_string())? { continue; }
        let file = asset_dir(source, false)?.join(name);
        if !fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
            return Err(format!("Couldn't move the pasted image {name}."));
        }
        write_asset(to, name, &crate::read_image_at(&file, &crate::SHOWN_IMAGE_EXTENSIONS)?)?;
    }
    Ok(())
}

/// The two folders the docs menu shows.
pub struct Places {
    /// The chat's own folder: the docs written for it.
    pub chat: PathBuf,
    /// The project's docs folder, shared by all its chats.
    pub project: PathBuf,
}

/// A doc in one of the menu's folders.
#[derive(Debug, Serialize)]
pub struct DocEntry {
    pub path: String,
    pub name: String,
    /// Its first heading, which the app shows as its name.
    pub title: Option<String>,
    /// When it last changed, in milliseconds since 1970.
    pub modified: u64,
    /// Pinned to the sidebar's pinned section. Set by the caller.
    pub pinned: bool,
}

/// The docs menu's two groups.
#[derive(Debug, Serialize)]
pub struct DocLists {
    pub chat: Vec<DocEntry>,
    pub project: Vec<DocEntry>,
}

/// The chat's docs and the project's, each newest first. Read fresh each
/// time the menu opens.
pub fn lists(places: &Places) -> DocLists {
    DocLists { chat: list(&places.chat), project: list(&places.project) }
}

/// How much of a file is read to find its title.
const HEAD: u64 = 4096;
/// The same for a page, whose `<title>` can sit under a long `<head>`.
const PAGE_HEAD: u64 = 64 * 1024;

/// The docs right in `folder`, newest first, leaving out hidden
/// files (like a save's side file), links, and leftovers with nothing in
/// them (an untitled doc never written in, old empty notes). A missing
/// folder has none.
fn list(folder: &Path) -> Vec<DocEntry> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut docs: Vec<DocEntry> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let head = head_of(&path)?;
            let leftover = is_markdown(&path) && (is_untitled(&path) || entry.file_name().eq_ignore_ascii_case("notes.md"));
            if leftover && is_blank(&head) {
                return None;
            }
            entry_with(&path, &head)
        })
        .collect();
    docs.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.cmp(&b.name)));
    docs
}

/// One doc as the menu shows it, or `None` if it isn't a doc there (hidden,
/// not markdown or HTML, a link, or gone).
pub fn entry(path: &Path) -> Option<DocEntry> {
    entry_with(path, &head_of(path)?)
}

/// The start of a doc's text. `None` for what the menu never shows.
fn head_of(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    if name.starts_with('.') || !is_doc(path) || !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let most = if is_page(path) { PAGE_HEAD } else { HEAD };
    fs::File::open(path).ok()?.take(most).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn entry_with(path: &Path, head: &str) -> Option<DocEntry> {
    let modified = fs::symlink_metadata(path)
        .ok()?
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    Some(DocEntry {
        path: path.display().to_string(),
        name: path.file_name()?.to_string_lossy().into_owned(),
        title: if is_page(path) { page_title(head) } else { title_of(head) },
        modified,
        pinned: false,
    })
}

/// A doc's name in the app: its first line with text, if that is a heading
/// (`# Title`, any level). The window has the same rule (`docTitle.ts`).
pub fn title_of(text: &str) -> Option<String> {
    let line = text.lines().find(|l| !l.trim().is_empty())?.trim();
    let marks = line.chars().take_while(|c| *c == '#').count();
    let rest = &line[marks..];
    if marks == 0 || marks > 6 || !rest.starts_with([' ', '\t']) {
        return None;
    }
    let title = rest.trim();
    // A closing run of #s (`# Title ##`) isn't part of it; `C#` is.
    let open = title.trim_end_matches('#');
    let title = if open.len() < title.len() && (open.is_empty() || open.ends_with([' ', '\t'])) { open.trim_end() } else { title };
    (!title.is_empty()).then(|| title.to_string())
}

/// A page's name in the app: what its `<title>` holds, if it has one with
/// text. The window has the same rule (`docTitle.ts`).
pub fn page_title(text: &str) -> Option<String> {
    // ASCII only, so places in `lower` are places in `text`.
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    let open = loop {
        let at = from + lower[from..].find("<title")?;
        let after = at + "<title".len();
        // `<titles>` is some other tag.
        match lower.as_bytes().get(after) {
            Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') => break after,
            _ => from = after,
        }
    };
    let start = open + lower[open..].find('>')? + 1;
    let end = start + lower[start..].find("</title")?;
    let title = text[start..end].split_whitespace().collect::<Vec<_>>().join(" ");
    let title = title
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    (!title.is_empty()).then_some(title)
}

/// Nothing written yet: no text besides heading marks.
fn is_blank(text: &str) -> bool {
    text.chars().all(|c| c == '#' || c.is_whitespace())
}

/// A doc the user started whose file hasn't taken a name yet: `untitled.md`,
/// `untitled-2.md`...
pub fn is_untitled(path: &Path) -> bool {
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    match stem.strip_prefix("untitled") {
        Some("") => true,
        Some(rest) => rest.strip_prefix('-').is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())),
        None => false,
    }
}

/// What a new doc holds: a heading waiting for its title.
pub const NEW_DOC: &str = "# ";

/// Starts a doc in `folder` (made if missing): `untitled.md`, or
/// `untitled-2.md`... when that is taken. Returns its path.
pub fn create(folder: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    for n in 1..1000 {
        let target = folder.join(if n == 1 { "untitled.md".to_string() } else { format!("untitled-{n}.md") });
        match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut out) => {
                use std::io::Write;
                out.write_all(NEW_DOC.as_bytes()).map_err(|e| e.to_string())?;
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Too many untitled docs there.".into())
}

/// Names an untitled doc's file after its title, once: `My plan` makes
/// `my-plan.md`, or `my-plan-2.md`... when a doc there has that name (in any
/// case). Any other doc keeps its name, and so does one whose title leaves
/// no words. Returns the new path, or `None` if nothing changed.
pub fn name_once(path: &Path, title: &str, places: &Places) -> Result<Option<PathBuf>, String> {
    let source = managed(path, places)?;
    let stem = file_stem_for(title);
    if !is_markdown(&source) || !is_untitled(&source) || stem.is_empty() || is_untitled(Path::new(&stem)) {
        return Ok(None);
    }
    let folder = source.parent().ok_or("That isn't a file.")?;
    let taken: HashSet<String> = fs::read_dir(folder)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_lowercase())
        .collect();
    let file = (1..1000)
        .map(|n| if n == 1 { format!("{stem}.md") } else { format!("{stem}-{n}.md") })
        .find(|file| !taken.contains(file))
        .ok_or("Too many docs with that name there.")?;
    fs::rename(&source, folder.join(&file)).map_err(|e| e.to_string())?;
    Ok(Some(path.with_file_name(&file)))
}

/// Removes, for good, an untitled doc nothing was written in: what closing
/// its tab does. Any other doc is left alone. Whether it was removed.
pub fn discard_empty(path: &Path, places: &Places) -> Result<bool, String> {
    let source = managed(path, places)?;
    if !is_markdown(&source) || !is_untitled(&source) || !is_blank(&String::from_utf8_lossy(&read_bytes(&source)?)) {
        return Ok(false);
    }
    fs::remove_file(&source).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Renames a doc in the chat's folder or the project's, keeping it in its
/// folder. A name without the doc's kind of ending (`.md` for markdown,
/// `.html` for a page) keeps the doc's own ending. A name another
/// doc there has (in any case, as Mac disks ignore case) is refused, so
/// nothing is overwritten. Returns the new path, or `None` if the name is
/// the same.
pub fn rename(path: &Path, name: &str, places: &Places) -> Result<Option<PathBuf>, String> {
    let source = managed(path, places)?;
    let name = name.trim();
    if name.is_empty() {
        return Err("Give it a name.".into());
    }
    if name.contains(['/', '\\', ':']) || name.starts_with('.') || name.chars().any(char::is_control) {
        return Err("A name can't have slashes or colons, or start with a dot.".into());
    }
    let named = Path::new(name);
    let same_kind = if is_page(&source) { is_page(named) } else { is_markdown(named) };
    let file = if same_kind {
        name.to_string()
    } else {
        let ext = source.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "md".into());
        format!("{name}.{ext}")
    };
    let own = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if file == own {
        return Ok(None);
    }
    let folder = source.parent().ok_or("That isn't a file.")?;
    let wanted = file.to_lowercase();
    let taken = fs::read_dir(folder)
        .map_err(|e| e.to_string())?
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy() != own && entry.file_name().to_string_lossy().to_lowercase() == wanted);
    if taken {
        return Err(format!("There's already a doc named {file}."));
    }
    fs::rename(&source, folder.join(&file)).map_err(|e| e.to_string())?;
    // The path as the window knows it, not the resolved one.
    Ok(Some(path.with_file_name(&file)))
}

/// Moves a doc in the chat's folder or the project's to the Trash.
pub fn delete(path: &Path, places: &Places) -> Result<(), String> {
    delete_with(path, places, to_trash)
}

fn delete_with(path: &Path, places: &Places, remove: impl FnOnce(&Path) -> Result<(), String>) -> Result<(), String> {
    remove(&managed(path, places)?)
}

/// Finder's way (the default) plays a sound and asks to control Finder, so
/// the Mac uses NSFileManager: no prompt, though Finder's "Put Back" won't
/// know where the doc came from.
fn to_trash(file: &Path) -> Result<(), String> {
    #[allow(unused_mut)]
    let mut trash = trash::TrashContext::default();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        trash.set_delete_method(DeleteMethod::NsFileManager);
    }
    trash.delete(file).map_err(|e| format!("Couldn't move it to the Trash: {e}"))
}

/// Whether a doc is one of the project's (not the chat's): only those are
/// pinned. An error for a path that is neither.
pub fn in_project(path: &Path, places: &Places) -> Result<bool, String> {
    let file = managed(path, places)?;
    Ok(fs::canonicalize(&places.project).is_ok_and(|folder| file.parent() == Some(folder.as_path())))
}

/// A doc the menu may rename or delete: a markdown or HTML file (not a link) right
/// inside the chat's folder or the project's docs folder. Returns it with
/// its folder resolved.
fn managed(path: &Path, places: &Places) -> Result<PathBuf, String> {
    if !path.is_absolute() || !is_doc(path) {
        return Err("Only markdown and HTML docs can be changed here.".into());
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err("That isn't a file.".into());
    };
    let gone = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => "That file doesn't exist.".to_string(),
        _ => e.to_string(),
    };
    let parent = fs::canonicalize(parent).map_err(gone)?;
    let inside = [&places.chat, &places.project].iter().filter_map(|f| fs::canonicalize(f).ok()).any(|f| f == parent);
    if !inside {
        return Err("Only this chat's docs and the project's docs can be changed here.".into());
    }
    let file = parent.join(name);
    if !fs::symlink_metadata(&file).map_err(gone)?.is_file() {
        return Err("That isn't a file.".into());
    }
    Ok(file)
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// An HTML file: a doc shown as a live page, not edited in the panel.
pub(crate) fn is_page(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

/// What the panel shows as a doc tab.
pub(crate) fn is_doc(path: &Path) -> bool {
    is_markdown(path) || is_page(path)
}

/// Moves a doc from the chat's folder into the project's docs folder (`docs`),
/// keeping its name, or adding `-2`, `-3`... when that is taken: nothing is
/// overwritten. Copied then removed, since a rename can't cross disks. Only a
/// doc inside the chat's folder. Returns the new path.
pub fn save_to_project(chat_folder: &Path, from: &Path, docs: &Path) -> Result<PathBuf, String> {
    let bytes = read_bytes(from)?;
    let folder = fs::canonicalize(chat_folder).map_err(|e| e.to_string())?;
    let source = fs::canonicalize(from).map_err(|e| e.to_string())?;
    if !source.starts_with(&folder) || source == folder {
        return Err("Only a doc from this chat's folder can be saved to the project.".into());
    }
    let name = source.file_name().ok_or("That isn't a file.")?;
    let as_path = Path::new(name);
    let stem = as_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = as_path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    move_into(&bytes, &source, docs, &stem, &ext)
}

/// A title as a file name: lower case words joined by dashes, at most 60 characters.
fn file_stem_for(title: &str) -> String {
    let mut stem = String::new();
    for word in title.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        let word = word.to_lowercase();
        if stem.len() + word.len() + 1 > 60 {
            break;
        }
        if !stem.is_empty() {
            stem.push('-');
        }
        stem.push_str(&word);
    }
    stem
}

/// Moves a project doc into the chat's folder, the way back from
/// `save_to_project`: same name, or `-2`, `-3`... when taken. Returns the
/// new path.
pub fn move_to_chat(path: &Path, places: &Places) -> Result<PathBuf, String> {
    let source = managed(path, places)?;
    let project = fs::canonicalize(&places.project).map_err(|e| e.to_string())?;
    if source.parent() != Some(project.as_path()) {
        return Err("Only a project doc can be moved into the chat.".into());
    }
    let bytes = read_bytes(&source)?;
    let stem = source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = source.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    move_into(&bytes, &source, &places.chat, &stem, &ext)
}

/// Writes `bytes` to `<folder>/<stem>.<ext>`, or `-2`, `-3`... when that is
/// taken, then removes `source`. The folder is made if it
/// isn't there. Copied then removed, since a rename can't cross disks.
fn move_into(bytes: &[u8], source: &Path, folder: &Path, stem: &str, ext: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    copy_pasted_images(bytes, source.parent().ok_or("No document folder.")?, folder)?;
    for n in 1..1000 {
        let file = if n == 1 { format!("{stem}.{ext}") } else { format!("{stem}-{n}.{ext}") };
        let target = folder.join(file);
        // `create_new` fails if the file is there, so a race can't overwrite.
        match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(mut out) => {
                use std::io::Write;
                if let Err(e) = out.write_all(bytes) {
                    let _ = fs::remove_file(&target);
                    return Err(e.to_string());
                }
                fs::remove_file(source).map_err(|e| e.to_string())?;
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Too many docs with that name there.".into())
}

/// A doc's bytes. Only absolute paths ending in `.md`, `.markdown`, `.html`
/// or `.htm`: the panel shows plans and docs, not whatever a link names.
pub(crate) fn read_bytes(path: &Path) -> Result<Vec<u8>, String> {
    if !is_doc(path) || !path.is_absolute() {
        return Err("Only markdown and HTML files open in the panel.".into());
    }
    let file = fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "That file doesn't exist.".to_string(),
        _ => e.to_string(),
    })?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("That isn't a file.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_DOC + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_DOC {
        return Err("That file is too big to show.".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tilde-docs-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_docs_only() {
        let docs = Docs::default();
        let dir = folder("read");
        let doc = dir.join("Plan.MD");
        fs::write(&doc, "# Plan\n").unwrap();
        let other = dir.join("notes.txt");
        fs::write(&other, "hi").unwrap();

        assert_eq!(docs.read(&doc).unwrap(), "# Plan\n");
        assert!(docs.read(&other).is_err());
        assert!(docs.read(&dir.join("missing.md")).is_err());
        assert!(docs.read(Path::new("Plan.md")).is_err(), "relative paths are refused");

        let big = dir.join("big.md");
        fs::write(&big, vec![b'a'; (MAX_DOC + 1) as usize]).unwrap();
        assert!(docs.read(&big).is_err());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_a_shown_document_is_saved() {
        let docs = Docs::default();
        let dir = folder("write");
        let doc = dir.join("a.md");
        fs::write(&doc, "one").unwrap();
        assert!(docs.write(&doc, "x").is_err(), "not read yet");
        assert_eq!(fs::read_to_string(&doc).unwrap(), "one");

        docs.read(&doc).unwrap();
        docs.write(&doc, "two").unwrap();
        assert_eq!(fs::read_to_string(&doc).unwrap(), "two");
        assert!(!dir.join(".a.md.tilde-save").exists());

        fs::remove_file(&doc).unwrap();
        assert!(docs.write(&doc, "three").is_err(), "a deleted file isn't made again");
        assert!(!doc.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn saving_keeps_permissions_and_links() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let docs = Docs::default();
        let dir = folder("keep");
        let real = dir.join("real.md");
        fs::write(&real, "one").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.join("link.md");
        symlink(&real, &link).unwrap();

        docs.read(&link).unwrap();
        docs.write(&link, "two").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "two");
        assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_chat_doc_moves_into_the_project() {
        let chat = folder("chat");
        let project = folder("project");
        let doc = chat.join("ideas.md");
        fs::write(&doc, "# Ideas").unwrap();
        fs::create_dir_all(project.join("docs")).unwrap();
        fs::write(project.join("docs/ideas.md"), "older").unwrap();

        let saved = save_to_project(&chat, &doc, &project.join("docs")).unwrap();
        assert_eq!(saved, project.join("docs/ideas-2.md"), "an existing doc isn't overwritten");
        assert_eq!(fs::read_to_string(&saved).unwrap(), "# Ideas");
        assert_eq!(fs::read_to_string(project.join("docs/ideas.md")).unwrap(), "older");
        assert!(!doc.exists());

        let txt = chat.join("a.txt");
        fs::write(&txt, "x").unwrap();
        assert!(save_to_project(&chat, &txt, &project.join("docs")).is_err(), "docs only");
        let outside = project.join("docs/ideas.md");
        assert!(save_to_project(&chat, &outside, &project.join("docs")).is_err(), "only from the chat folder");

        fs::remove_dir_all(&chat).unwrap();
        fs::remove_dir_all(&project).unwrap();
    }

    #[test]
    fn pasted_image_links_survive_naming_promotion_and_moving_back() {
        let (root, places) = places("paste-move");
        let docs = Docs::default();
        let src = format!("assets/paste-{}.png", uuid::Uuid::new_v4());
        let other = format!("assets/paste-{}.jpg", uuid::Uuid::new_v4());
        let doc = create(&places.chat).unwrap();
        assert!(docs.save_image(&doc, &src, b"png").is_err(), "only a shown file");
        docs.read(&doc).unwrap();
        docs.save_image(&doc, &src, b"png").unwrap();
        docs.save_image(&doc, &other, b"jpg").unwrap();
        let text = format!("# Pictures\n![First]({src})\n![Second]({other})");
        docs.write(&doc, &text).unwrap();
        let named = name_once(&doc, "Pictures", &places).unwrap().unwrap();
        let moved = save_to_project(&places.chat, &named, &places.project).unwrap();
        assert_eq!(docs.read(&moved).unwrap(), text);
        assert_eq!(fs::read(places.project.join(&src)).unwrap(), b"png");
        assert_eq!(fs::read(places.project.join(&other)).unwrap(), b"jpg");
        // A collision doesn't replace a different picture or remove the source doc.
        fs::write(places.chat.join(&src), b"bad").unwrap();
        assert!(move_to_chat(&moved, &places).is_err());
        assert!(moved.exists());
        assert_eq!(fs::read(places.chat.join(&src)).unwrap(), b"bad");
        fs::remove_file(places.chat.join(&src)).unwrap();
        let back = move_to_chat(&moved, &places).unwrap();
        assert_eq!(docs.read(&back).unwrap(), text);
        assert_eq!(fs::read(places.chat.join(&src)).unwrap(), b"png");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pasted_images_can_only_create_generated_asset_names() {
        let (root, places) = places("paste-name");
        let docs = Docs::default();
        let doc = create(&places.chat).unwrap();
        docs.read(&doc).unwrap();
        for src in ["../other.png", "assets/../../other.png", "assets/existing.png", "assets/paste-123.png",
            "assets/paste-00000000-0000-0000-0000-000000000000.exe"] {
            assert!(docs.save_image(&doc, src, b"img").is_err(), "{src}");
        }
        assert!(!places.chat.join("assets").exists());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&places.project, places.chat.join("assets")).unwrap();
            let src = format!("assets/paste-{}.png", uuid::Uuid::new_v4());
            assert!(docs.save_image(&doc, &src, b"img").is_err());
            assert_eq!(fs::read_dir(&places.project).unwrap().count(), 0);
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn text_that_isnt_utf8_is_shown_but_not_saved() {
        let docs = Docs::default();
        let dir = folder("bytes");
        let doc = dir.join("b.md");
        fs::write(&doc, [b'a', 0xff, b'b']).unwrap();
        assert_eq!(docs.read(&doc).unwrap(), "a\u{fffd}b");
        assert!(docs.write(&doc, "ab").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A chat folder and a project docs folder, under one root.
    fn places(name: &str) -> (PathBuf, Places) {
        let root = folder(name);
        let chat = root.join("chat");
        let project = root.join("docs");
        fs::create_dir_all(&chat).unwrap();
        fs::create_dir_all(&project).unwrap();
        (root, Places { chat, project })
    }

    fn names(docs: &[DocEntry]) -> Vec<&str> {
        docs.iter().map(|d| d.name.as_str()).collect()
    }

    #[test]
    fn the_menu_lists_docs_newest_first() {
        let (root, places) = places("list");
        let old = places.chat.join("old.md");
        fs::write(&old, "a").unwrap();
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        fs::File::options().write(true).open(&old).unwrap().set_modified(past).unwrap();
        fs::write(places.chat.join("new.markdown"), "b").unwrap();
        fs::write(places.chat.join("a.txt"), "c").unwrap();
        fs::write(places.chat.join(".new.md.tilde-save"), "d").unwrap();
        fs::write(places.chat.join(".hidden.md"), "d").unwrap();
        fs::create_dir_all(places.chat.join("folder.md")).unwrap();
        fs::write(places.project.join("TODO.md"), "intro\n# Not the title").unwrap();
        // Leftovers with nothing in them aren't listed; ones with text are.
        fs::write(places.chat.join("untitled.md"), "# ").unwrap();
        fs::write(places.chat.join("notes.md"), " \n").unwrap();
        fs::write(places.project.join("untitled-2.md"), "# Draft\nx").unwrap();
        fs::File::options().write(true).open(places.project.join("untitled-2.md")).unwrap().set_modified(past).unwrap();

        let lists = lists(&places);
        assert_eq!(names(&lists.chat), ["new.markdown", "old.md"]);
        assert_eq!(names(&lists.project), ["TODO.md", "untitled-2.md"]);
        assert_eq!(lists.project[0].title, None, "only a heading on the first line with text names a doc");
        assert_eq!(lists.project[1].title.as_deref(), Some("Draft"));
        fs::remove_file(places.project.join("untitled-2.md")).unwrap();
        let lists = super::lists(&places);
        assert_eq!(names(&lists.project), ["TODO.md"]);
        assert_eq!(lists.project[0].path, places.project.join("TODO.md").display().to_string());

        let missing = Places { chat: root.join("nope"), project: root.join("none") };
        let empty = super::lists(&missing);
        assert!(empty.chat.is_empty() && empty.project.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_doc_is_renamed_in_its_folder() {
        let (root, places) = places("rename");
        let doc = places.chat.join("ideas.md");
        fs::write(&doc, "x").unwrap();
        let renamed = rename(&doc, " plan ", &places).unwrap().unwrap();
        assert_eq!(renamed, places.chat.join("plan.md"), "keeps its ending");
        assert_eq!(fs::read_to_string(&renamed).unwrap(), "x");
        assert!(!doc.exists());

        let todo = places.project.join("TODO.md");
        fs::write(&todo, "y").unwrap();
        assert_eq!(rename(&todo, "later.markdown", &places).unwrap().unwrap(), places.project.join("later.markdown"));
        assert_eq!(rename(&renamed, "plan", &places).unwrap(), None, "the same name changes nothing");
        assert_eq!(rename(&renamed, "Plan", &places).unwrap().unwrap(), places.chat.join("Plan.md"), "a change of case");
        assert!(places.chat.join("Plan.md").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_rename_never_overwrites_or_leaves_its_folder() {
        let (root, places) = places("rename-refused");
        let doc = places.chat.join("a.md");
        fs::write(&doc, "a").unwrap();
        fs::write(places.chat.join("B.md"), "b").unwrap();

        assert!(rename(&doc, "b", &places).unwrap_err().contains("already"), "taken in another case");
        for bad in ["", "  ", "../x", "x/y", "x\\y", ".x", "a:b"] {
            assert!(rename(&doc, bad, &places).is_err(), "{bad:?}");
        }
        assert_eq!(fs::read_to_string(&doc).unwrap(), "a");
        assert_eq!(fs::read_to_string(places.chat.join("B.md")).unwrap(), "b");

        let outside = root.join("outside.md");
        fs::write(&outside, "o").unwrap();
        assert!(rename(&outside, "moved", &places).is_err());
        let nested = places.project.join("sub");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("deep.md"), "d").unwrap();
        assert!(rename(&nested.join("deep.md"), "up", &places).is_err(), "only right inside the folders");
        assert!(rename(&places.project.join("sub/../../outside.md"), "x", &places).is_err());
        assert!(rename(&Path::new("a.md"), "x", &places).is_err(), "relative paths are refused");
        assert_eq!(rename(&places.chat.join("gone.md"), "x", &places).unwrap_err(), "That file doesn't exist.");
        assert!(outside.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_folders_is_left_alone() {
        let (root, places) = places("rename-link");
        let outside = root.join("outside.md");
        fs::write(&outside, "o").unwrap();
        let link = places.project.join("link.md");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(rename(&link, "x", &places).is_err());
        assert!(delete_with(&link, &places, |_| Ok(())).is_err());
        assert!(lists(&places).project.is_empty(), "links aren't listed");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_the_menus_docs_are_deleted() {
        let (root, places) = places("delete");
        let doc = places.project.join("TODO.md");
        fs::write(&doc, "t").unwrap();
        let outside = root.join("outside.md");
        fs::write(&outside, "o").unwrap();
        let mut removed = Vec::new();
        delete_with(&doc, &places, |file| {
            removed.push(file.to_path_buf());
            Ok(())
        })
        .unwrap();
        assert_eq!(removed, [fs::canonicalize(&doc).unwrap()]);
        assert!(delete_with(&outside, &places, |_| Ok(())).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_forgotten_doc_cant_be_saved() {
        let docs = Docs::default();
        let (root, places) = places("forget");
        let doc = places.chat.join("a.md");
        fs::write(&doc, "one").unwrap();
        docs.read(&doc).unwrap();
        let renamed = rename(&doc, "b", &places).unwrap().unwrap();
        docs.forget(&doc);
        docs.read(&renamed).unwrap();
        fs::write(&doc, "back").unwrap();
        assert!(docs.write(&doc, "x").is_err(), "the old path is forgotten");
        docs.write(&renamed, "two").unwrap();
        assert_eq!(fs::read_to_string(&renamed).unwrap(), "two");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_project_doc_moves_back_into_the_chat() {
        let (root, places) = places("to-chat");
        let todo = places.project.join("TODO.md");
        fs::write(&todo, "t").unwrap();
        fs::write(places.chat.join("TODO.md"), "older").unwrap();
        let moved = move_to_chat(&todo, &places).unwrap();
        assert_eq!(moved, places.chat.join("TODO-2.md"), "nothing is overwritten");
        assert_eq!(fs::read_to_string(&moved).unwrap(), "t");
        assert!(!todo.exists());

        let chat_doc = places.chat.join("a.md");
        fs::write(&chat_doc, "a").unwrap();
        assert!(move_to_chat(&chat_doc, &places).is_err(), "only from the project");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_docs_title_is_its_first_heading() {
        // The window has the same rule (`docTitle.ts`): keep the two in step.
        for (text, title) in [
            ("# Plan", Some("Plan")),
            ("\n\n  ## Second level  \nbody", Some("Second level")),
            ("###### Six", Some("Six")),
            ("# Closed ##", Some("Closed")),
            ("# C#", Some("C#")),
            ("# ", None),
            ("#", None),
            ("#Tag", None),
            ("####### Seven", None),
            ("intro\n# Later", None),
            ("", None),
        ] {
            assert_eq!(title_of(text).as_deref(), title, "{text:?}");
        }
    }

    #[test]
    fn a_new_doc_is_untitled_and_numbered() {
        let (root, places) = places("create");
        let first = create(&places.chat).unwrap();
        assert_eq!(first, places.chat.join("untitled.md"));
        assert_eq!(fs::read_to_string(&first).unwrap(), NEW_DOC);
        assert_eq!(create(&places.chat).unwrap(), places.chat.join("untitled-2.md"));
        assert_eq!(create(&root.join("not/there/yet")).unwrap(), root.join("not/there/yet/untitled.md"));
        for (name, untitled) in [("untitled.md", true), ("Untitled-12.md", true), ("untitled-.md", false), ("untitled-a.md", false), ("untitled2.md", false), ("plan.md", false)] {
            assert_eq!(is_untitled(Path::new(name)), untitled, "{name}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_untitled_doc_takes_its_title_as_its_name_once() {
        let (root, places) = places("name-once");
        let doc = create(&places.chat).unwrap();
        assert_eq!(name_once(&doc, "?!", &places).unwrap(), None, "a title with no words names nothing");
        assert_eq!(name_once(&doc, "Untitled 2", &places).unwrap(), None, "still untitled");
        fs::write(places.chat.join("My-Plan.md"), "older").unwrap();
        let named = name_once(&doc, "My plan!", &places).unwrap().unwrap();
        assert_eq!(named, places.chat.join("my-plan-2.md"), "a doc with that name, in any case, is kept");
        assert_eq!(fs::read_to_string(&named).unwrap(), NEW_DOC);
        assert!(!doc.exists());
        assert_eq!(name_once(&named, "Other", &places).unwrap(), None, "a named doc keeps its name");

        let outside = root.join("untitled.md");
        fs::write(&outside, "o").unwrap();
        assert!(name_once(&outside, "Moved", &places).is_err(), "only the menu's docs");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_an_untitled_doc_with_nothing_in_it_is_discarded() {
        let (root, places) = places("discard");
        let blank = create(&places.project).unwrap();
        assert!(discard_empty(&blank, &places).unwrap());
        assert!(!blank.exists());

        let written = create(&places.chat).unwrap();
        fs::write(&written, "# \n- milk").unwrap();
        assert!(!discard_empty(&written, &places).unwrap(), "it has text");
        let named = places.chat.join("plan.md");
        fs::write(&named, "").unwrap();
        assert!(!discard_empty(&named, &places).unwrap(), "it has a name");
        assert!(written.exists() && named.exists());
        let outside = root.join("untitled.md");
        fs::write(&outside, "").unwrap();
        assert!(discard_empty(&outside, &places).is_err());
        assert!(outside.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_page_is_a_doc_that_is_only_looked_at() {
        let (root, places) = places("page");
        let docs = Docs::default();
        let page = places.chat.join("Mock.HTML");
        fs::write(&page, "<!doctype html>\n<html><head>\n<title>\n  Sign &amp; in\n</title></head><body>hi</body></html>").unwrap();
        let plain = places.project.join("bare.htm");
        fs::write(&plain, "<p>no title</p>").unwrap();

        assert!(docs.read(&page).unwrap().contains("<body>hi</body>"));
        assert!(docs.write(&page, "changed").is_err(), "a page is never saved from the panel");
        assert!(docs.save_image(&page, &format!("assets/paste-{}.png", uuid::Uuid::new_v4()), b"png").is_err());

        let lists = lists(&places);
        assert_eq!(names(&lists.chat), ["Mock.HTML"]);
        assert_eq!(lists.chat[0].title.as_deref(), Some("Sign & in"));
        assert_eq!(lists.project[0].title, None);
        assert!(entry(&plain).is_some(), "a pinned page stays a doc");

        // A page keeps its ending; a markdown ending is only part of its name.
        let renamed = rename(&page, "sign in", &places).unwrap().unwrap();
        assert_eq!(renamed.file_name().unwrap(), "sign in.HTML");
        let again = rename(&renamed, "login.html", &places).unwrap().unwrap();
        assert_eq!(again.file_name().unwrap(), "login.html");
        let odd = rename(&again, "login.md", &places).unwrap().unwrap();
        assert_eq!(odd.file_name().unwrap(), "login.md.html");

        // An untitled page is no leftover of the user's: never renamed or dropped by the tab.
        let untitled = places.chat.join("untitled.html");
        fs::write(&untitled, "").unwrap();
        assert_eq!(name_once(&untitled, "Anything", &places).unwrap(), None);
        assert!(!discard_empty(&untitled, &places).unwrap());
        assert!(untitled.exists());

        let moved = save_to_project(&places.chat, &odd, &places.project).unwrap();
        assert_eq!(moved.file_name().unwrap(), "login.md.html");
        delete_with(&moved, &places, |file| fs::remove_file(file).map_err(|e| e.to_string())).unwrap();
        assert!(!moved.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_pages_title_is_its_title_tag() {
        // Keep in step with `pageTitle` in docTitle.ts.
        assert_eq!(page_title("<html><head><title>Plan</title>").as_deref(), Some("Plan"));
        assert_eq!(page_title("<TITLE lang=\"en\">A  &lt;b&gt;\n title</TITLE>").as_deref(), Some("A <b> title"));
        assert_eq!(page_title("<titles>no</titles><title>yes</title>").as_deref(), Some("yes"));
        assert_eq!(page_title("<title>  </title>"), None);
        assert_eq!(page_title("<title>never closed"), None);
        assert_eq!(page_title("<h1>Heading</h1>"), None);
    }
}
