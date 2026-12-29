//! Ventana de Rastro. El escaneo corre fuera de este hilo; aquí solo se pinta.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::Result;
use rastro::format::{format_count, format_size, format_when};
use rastro::recover::recover_one;
use rastro::scan::{describe_source, scan, Hit, Kind, Locator, ScanControl};
use slint::{Image, Model, Rgba8Pixel, SharedPixelBuffer, VecModel, Weak};

slint::include_modules!();

struct Core {
    hits: Vec<Hit>,
    thumbs: Vec<Option<Image>>,
    visible: Vec<usize>,
    filter: String,
    query: String,
    current: Option<usize>,
    source: Option<PathBuf>,
    source_title: String,
    source_meta: String,
    scanning: bool,
    demo: bool,
    gen: u64,
    preview_ticket: u64,
    cancel: Arc<AtomicBool>,
}

struct Session {
    core: Core,
    model: Rc<VecModel<FileItem>>,
}

thread_local! {
    static SESSION: std::cell::RefCell<Option<Rc<std::cell::RefCell<Session>>>> =
        const { std::cell::RefCell::new(None) };
}

fn session_handle() -> Rc<std::cell::RefCell<Session>> {
    SESSION.with(|slot| {
        slot.borrow()
            .as_ref()
            .expect("la sesión vive en el hilo de la ventana")
            .clone()
    })
}

pub fn run(initial: Option<PathBuf>, demo: bool) -> Result<()> {
    let ui = MainWindow::new()?;
    let model = Rc::new(VecModel::<FileItem>::from(Vec::new()));
    ui.set_files(model.clone().into());
    let session = Rc::new(std::cell::RefCell::new(Session {
        core: Core {
            hits: Vec::new(),
            thumbs: Vec::new(),
            visible: Vec::new(),
            filter: "all".into(),
            query: String::new(),
            current: None,
            source: None,
            source_title: "Sin origen".into(),
            source_meta: "Elige una carpeta o una imagen".into(),
            scanning: false,
            demo: false,
            gen: 0,
            preview_ticket: 0,
            cancel: Arc::new(AtomicBool::new(false)),
        },
        model,
    }));
    apply_chrome(&ui, &session.borrow().core);
    SESSION.with(|slot| *slot.borrow_mut() = Some(session.clone()));

    let pending = Rc::new(std::cell::RefCell::new(initial.map(|path| (path, demo))));
    wire(&ui, &session, &pending);
    ui.run()?;
    Ok(())
}

fn wire(ui: &MainWindow, session: &Rc<std::cell::RefCell<Session>>, pending: &Rc<std::cell::RefCell<Option<(PathBuf, bool)>>>) {
    let weak = ui.as_weak();

    ui.on_startup({
        let weak = weak.clone();
        let session = session.clone();
        let pending = pending.clone();
        move || {
            let Some((path, demo)) = pending.borrow_mut().take() else {
                return;
            };
            begin_scan(&weak, &session, path, demo);
        }
    });

    ui.on_open_folder({
        let weak = weak.clone();
        let session = session.clone();
        move || {
            if let Some(path) = rfd::FileDialog::new().set_title("Carpeta a analizar").pick_folder() {
                begin_scan(&weak, &session, path, false);
            }
        }
    });

    ui.on_open_image({
        let weak = weak.clone();
        let session = session.clone();
        move || {
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Imagen de disco o archivo")
                .pick_file()
            {
                begin_scan(&weak, &session, path, false);
            }
        }
    });

    ui.on_back({
        let weak = weak.clone();
        let session = session.clone();
        move || {
            let mut session = session.borrow_mut();
            session.core.cancel.store(true, Ordering::Relaxed);
            session.core.scanning = false;
            session.core.hits.clear();
            session.core.thumbs.clear();
            session.core.visible.clear();
            session.core.current = None;
            session.core.source = None;
            session.core.source_title = "Sin origen".into();
            session.core.source_meta = "Elige una carpeta o una imagen".into();
            session.core.filter = "all".into();
            session.core.query.clear();
            session.model.set_vec(Vec::new());
            if let Some(ui) = weak.upgrade() {
                clear_preview(&ui);
                apply_chrome(&ui, &session.core);
            }
        }
    });

    ui.on_set_filter({
        let weak = weak.clone();
        let session = session.clone();
        move |key| {
            let mut session = session.borrow_mut();
            session.core.filter = key.to_string();
            refill(&mut session);
            if let Some(ui) = weak.upgrade() {
                apply_chrome(&ui, &session.core);
                show_current(&ui, &mut session);
            }
        }
    });

    ui.on_query_edited({
        let weak = weak.clone();
        let session = session.clone();
        move |text| {
            let mut session = session.borrow_mut();
            session.core.query = text.to_string();
            refill(&mut session);
            if let Some(ui) = weak.upgrade() {
                apply_chrome(&ui, &session.core);
                show_current(&ui, &mut session);
            }
        }
    });

    ui.on_toggle({
        let weak = weak.clone();
        let session = session.clone();
        move |idx| {
            let mut session = session.borrow_mut();
            let Some(hit_i) = session.core.visible.get(idx as usize).copied() else {
                return;
            };
            session.core.hits[hit_i].checked = !session.core.hits[hit_i].checked;
            let item = make_item(
                &session.core.hits[hit_i],
                session.core.thumbs[hit_i].as_ref(),
            );
            session.model.set_row_data(idx as usize, item);
            if let Some(ui) = weak.upgrade() {
                apply_chrome(&ui, &session.core);
            }
        }
    });

    ui.on_activate({
        let weak = weak.clone();
        let session = session.clone();
        move |idx| {
            let hit_i = {
                let session = session.borrow();
                session.core.visible.get(idx as usize).copied()
            };
            let Some(hit_i) = hit_i else { return };
            select(hit_i, &weak, &session);
        }
    });

    ui.on_step({
        let weak = weak.clone();
        let session = session.clone();
        move |delta| {
            let hit_i = {
                let core = &session.borrow().core;
                if core.visible.is_empty() {
                    return;
                }
                let pos = core
                    .current
                    .and_then(|cur| core.visible.iter().position(|i| *i == cur))
                    .unwrap_or(0);
                let next = (pos as i32 + delta).clamp(0, core.visible.len() as i32 - 1) as usize;
                core.visible[next]
            };
            select(hit_i, &weak, &session);
            if let Some(ui) = weak.upgrade() {
                let vis = session
                    .borrow()
                    .core
                    .visible
                    .iter()
                    .position(|i| *i == hit_i)
                    .unwrap_or(0);
                ui.invoke_reveal(vis as i32);
            }
        }
    });

    ui.on_toggle_current({
        let weak = weak.clone();
        let session = session.clone();
        move || {
            let idx = {
                let core = &session.borrow().core;
                let Some(cur) = core.current else { return };
                core.visible.iter().position(|i| *i == cur)
            };
            let Some(idx) = idx else { return };
            let mut session = session.borrow_mut();
            let hit_i = session.core.visible[idx];
            session.core.hits[hit_i].checked = !session.core.hits[hit_i].checked;
            let item = make_item(
                &session.core.hits[hit_i],
                session.core.thumbs[hit_i].as_ref(),
            );
            session.model.set_row_data(idx, item);
            if let Some(ui) = weak.upgrade() {
                apply_chrome(&ui, &session.core);
            }
        }
    });

    ui.on_recover({
        let weak = weak.clone();
        let session = session.clone();
        move || recover_selected(&weak, &session)
    });
}

fn begin_scan(weak: &Weak<MainWindow>, session: &Rc<std::cell::RefCell<Session>>, path: PathBuf, demo: bool) {
    let cancel = {
        let mut session = session.borrow_mut();
        session.core.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        session.core.cancel = Arc::clone(&cancel);
        session.core.gen += 1;
        session.core.preview_ticket += 1;
        session.core.hits.clear();
        session.core.thumbs.clear();
        session.core.visible.clear();
        session.core.current = None;
        session.core.scanning = true;
        session.core.demo = demo;
        let (title, meta) = describe_source(&path);
        session.core.source_title = title;
        session.core.source_meta = meta;
        session.core.source = Some(path.clone());
        if demo {
            session.core.filter = "image".into();
        }
        session.model.set_vec(Vec::new());
        if let Some(ui) = weak.upgrade() {
            clear_preview(&ui);
            ui.set_error("".into());
            ui.set_progress(0.02);
            apply_chrome(&ui, &session.core);
        }
        cancel
    };
    let gen = session.borrow().core.gen;
    let weak = weak.clone();
    std::thread::Builder::new()
        .name("rastro-scan".into())
        .spawn(move || {
            let ctrl = ScanControl { cancel: Arc::clone(&cancel) };
            let mut batch = Vec::new();
            let result = scan(
                &path,
                &ctrl,
                |hit| {
                    batch.push(hit);
                    if batch.len() >= 48 {
                        dispatch_batch(&weak, gen, std::mem::take(&mut batch));
                    }
                },
                |progress| {
                    let weak = weak.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_progress(progress);
                        }
                    });
                },
            );
            if !batch.is_empty() {
                dispatch_batch(&weak, gen, batch);
            }
            let weak = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                finish_scan(&weak, gen, result);
            });
        })
        .ok();
}

fn dispatch_batch(weak: &Weak<MainWindow>, gen: u64, batch: Vec<Hit>) {
    let weak = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(ui) = weak.upgrade() else { return };
        let session = session_handle();
        let mut session = session.borrow_mut();
        if session.core.gen != gen {
            return;
        }
        for hit in batch {
            let show = matches(&hit, &session.core.filter, &session.core.query);
            let item = make_item(&hit, None);
            session.core.thumbs.push(None);
            session.core.hits.push(hit);
            if show {
                let idx = session.core.hits.len() - 1;
                session.core.visible.push(idx);
                session.model.push(item);
            }
        }
        apply_chrome(&ui, &session.core);
    });
}

fn finish_scan(weak: &Weak<MainWindow>, gen: u64, result: Result<usize>) {
    let session = session_handle();
    let Some(ui) = weak.upgrade() else { return };
    let start_thumbs;
    {
        let mut session = session.borrow_mut();
        if session.core.gen != gen {
            return;
        }
        session.core.scanning = false;
        if let Err(err) = result {
            ui.set_error(err.to_string().into());
        }
        sort_hits(&mut session.core);
        if session.core.demo {
            session.core.filter = "image".into();
            let mut marked = 0;
            for hit in &mut session.core.hits {
                if hit.kind == Kind::Image && marked < 3 {
                    hit.checked = true;
                    marked += 1;
                }
            }
        }
        refill(&mut session);
        apply_chrome(&ui, &session.core);
        start_thumbs = !session.core.hits.is_empty();
    }
    let first = session.borrow().core.visible.first().copied();
    if let Some(hit_i) = first {
        select(hit_i, weak, &session);
    }
    if start_thumbs {
        spawn_thumbs(gen);
    }
}

fn sort_hits(core: &mut Core) {
    let mut pairs: Vec<(Hit, Option<Image>)> = core
        .hits
        .drain(..)
        .zip(core.thumbs.drain(..))
        .collect();
    pairs.sort_by(|a, b| a.0.folder.cmp(&b.0.folder).then(a.0.name.cmp(&b.0.name)));
    for (hit, thumb) in pairs {
        core.hits.push(hit);
        core.thumbs.push(thumb);
    }
}

fn select(hit_i: usize, weak: &Weak<MainWindow>, session: &Rc<std::cell::RefCell<Session>>) {
    let Some(ui) = weak.upgrade() else { return };
    let ticket = {
        let mut session = session.borrow_mut();
        session.core.current = Some(hit_i);
        session.core.preview_ticket += 1;
        let ticket = session.core.preview_ticket;
        let vis = session
            .core
            .visible
            .iter()
            .position(|i| *i == hit_i)
            .map(|i| i as i32)
            .unwrap_or(-1);
        ui.set_current_visible(vis);
        let hit = &session.core.hits[hit_i];
        ui.set_preview_name(hit.name.clone().into());
        ui.set_preview_size(format_size(hit.size).into());
        ui.set_preview_date(
            hit.modified
                .map(format_when)
                .unwrap_or_else(|| "—".into())
                .into(),
        );
        ui.set_preview_confidence(hit.confidence.label().into());
        ui.set_preview_level(hit.confidence.level().into());
        ui.set_breadcrumb(hit.folder.clone().into());
        ui.set_has_preview(false);
        ui.set_preview_dims(if hit.kind == Kind::Image { "…".into() } else { "—".into() });
        apply_chrome(&ui, &session.core);
        if hit.kind != Kind::Image || hit.size > 40 * 1024 * 1024 {
            return;
        }
        ticket
    };
    let locator = session.borrow().core.hits[hit_i].locator.clone();
    let size = session.borrow().core.hits[hit_i].size;
    let weak = weak.clone();
    std::thread::spawn(move || {
        let decoded = read_bytes(&locator, size.min(40 * 1024 * 1024)).and_then(decode_views);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            let session = session_handle();
            let mut session = session.borrow_mut();
            if session.core.preview_ticket != ticket {
                return;
            }
            let Some((w, h, preview, thumb)) = decoded else {
                ui.set_preview_dims("—".into());
                return;
            };
            ui.set_preview(Image::from_rgba8(preview));
            ui.set_has_preview(true);
            ui.set_preview_dims(format_dims(w, h).into());
            let image = Image::from_rgba8(thumb);
            if hit_i < session.core.thumbs.len() {
                session.core.thumbs[hit_i] = Some(image.clone());
                if let Some(vis) = session.core.visible.iter().position(|i| *i == hit_i) {
                    let item = make_item(&session.core.hits[hit_i], Some(&image));
                    session.model.set_row_data(vis, item);
                }
            }
        });
    });
}

fn spawn_thumbs(gen: u64) {
    let session = session_handle();
    let jobs: Vec<(usize, Locator, u64)> = {
        let core = &session.borrow().core;
        core.hits
            .iter()
            .enumerate()
            .filter(|(_, hit)| hit.kind == Kind::Image && hit.size > 0 && hit.size <= 8 * 1024 * 1024)
            .take(80)
            .map(|(i, hit)| (i, hit.locator.clone(), hit.size))
            .collect()
    };
    let cancel = Arc::clone(&session.borrow().core.cancel);
    std::thread::spawn(move || {
        for (hit_i, locator, size) in jobs {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let Some(bytes) = read_bytes(&locator, size) else { continue };
            let Some(buf) = decode_thumb(&bytes) else { continue };
            let _ = slint::invoke_from_event_loop(move || {
                let session = session_handle();
                let mut session = session.borrow_mut();
                if session.core.gen != gen || hit_i >= session.core.hits.len() {
                    return;
                }
                let image = Image::from_rgba8(buf);
                session.core.thumbs[hit_i] = Some(image.clone());
                if let Some(vis) = session.core.visible.iter().position(|i| *i == hit_i) {
                    let item = make_item(&session.core.hits[hit_i], Some(&image));
                    session.model.set_row_data(vis, item);
                }
            });
        }
    });
}

fn recover_selected(weak: &Weak<MainWindow>, session: &Rc<std::cell::RefCell<Session>>) {
    let (hits, root) = {
        let core = &session.borrow().core;
        if core.scanning {
            return;
        }
        let Some(source) = core.source.clone() else { return };
        let hits: Vec<Hit> = core.hits.iter().filter(|h| h.checked).cloned().collect();
        if hits.is_empty() {
            return;
        }
        (hits, source)
    };
    let Some(dest) = rfd::FileDialog::new().set_title("Carpeta de destino").pick_folder() else {
        return;
    };
    let weak = weak.clone();
    std::thread::spawn(move || {
        let mut copied = 0usize;
        let mut error = None;
        for hit in &hits {
            match recover_one(hit, &root, &dest) {
                Ok(_) => copied += 1,
                Err(err) => {
                    error = Some(err.to_string());
                    break;
                }
            }
        }
        let _ = slint::invoke_from_event_loop(move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(error) = error {
                ui.set_error(format!("Copiados {copied}. {error}").into());
            } else {
                ui.set_error("".into());
                let n = if copied == 1 { "archivo" } else { "archivos" };
                ui.set_footer_left(format!("Copiados {copied} {n} en {}", dest.display()).into());
            }
        });
    });
}

fn show_current(ui: &MainWindow, session: &mut Session) {
    let vis = session
        .core
        .current
        .and_then(|cur| session.core.visible.iter().position(|i| *i == cur))
        .map(|i| i as i32)
        .unwrap_or(-1);
    ui.set_current_visible(vis);
    if vis < 0 {
        clear_preview(ui);
    }
}

fn clear_preview(ui: &MainWindow) {
    ui.set_has_preview(false);
    ui.set_preview_name("".into());
    ui.set_preview_size("—".into());
    ui.set_preview_dims("—".into());
    ui.set_preview_date("—".into());
    ui.set_preview_confidence("—".into());
    ui.set_preview_level("".into());
    ui.set_breadcrumb("".into());
    ui.set_current_visible(-1);
}

fn refill(session: &mut Session) {
    session.core.visible.clear();
    let mut items = Vec::new();
    for (i, hit) in session.core.hits.iter().enumerate() {
        if matches(hit, &session.core.filter, &session.core.query) {
            session.core.visible.push(i);
            items.push(make_item(hit, session.core.thumbs[i].as_ref()));
        }
    }
    session.model.set_vec(items);
}

fn apply_chrome(ui: &MainWindow, core: &Core) {
    let (title, body) = empty_copy(core);
    ui.set_show_empty(core.visible.is_empty());
    ui.set_scanning(core.scanning);
    ui.set_empty_title(title.into());
    ui.set_empty_body(body.into());
    ui.set_source_title(core.source_title.clone().into());
    ui.set_source_meta(core.source_meta.clone().into());
    ui.set_filter(core.filter.clone().into());
    ui.set_footer_left(footer(core).into());
    let selected = core.hits.iter().filter(|h| h.checked).count();
    ui.set_can_recover(!core.scanning && selected > 0);
    ui.set_button_label(button_label(selected, core.scanning).into());
    let counts = count_kinds(&core.hits);
    ui.set_count_all(format_count(counts[0]).into());
    ui.set_count_image(format_count(counts[1]).into());
    ui.set_count_video(format_count(counts[2]).into());
    ui.set_count_document(format_count(counts[3]).into());
    ui.set_count_audio(format_count(counts[4]).into());
    ui.set_count_other(format_count(counts[5]).into());
    if let Some(hit) = core.current.and_then(|i| core.hits.get(i)) {
        ui.set_breadcrumb(hit.folder.clone().into());
    }
}

fn empty_copy(core: &Core) -> (&'static str, &'static str) {
    if core.scanning && core.hits.is_empty() {
        ("Analizando…", "Leyendo el origen. No se escribe nada en él.")
    } else if core.source.is_some() && core.hits.is_empty() {
        (
            "No hay archivos reconocibles",
            "Prueba con otra carpeta o con una imagen de disco.",
        )
    } else if core.source.is_some() && core.visible.is_empty() {
        ("Nada en este filtro", "Elige otro tipo o borra la búsqueda.")
    } else {
        (
            "Elige qué analizar",
            "Una carpeta o una imagen de disco. El origen no se modifica.",
        )
    }
}

fn footer(core: &Core) -> String {
    if core.scanning {
        return format!(
            "Buscando… · {} encontrados",
            format_count(core.hits.len() as u64)
        );
    }
    let selected: Vec<&Hit> = core.hits.iter().filter(|h| h.checked).collect();
    if selected.is_empty() {
        return "Nada seleccionado".into();
    }
    let bytes = selected.iter().map(|h| h.size).sum::<u64>();
    let folder = core
        .current
        .and_then(|i| core.hits.get(i))
        .map(|h| h.folder.as_str())
        .unwrap_or(core.source_title.as_str());
    let word = if selected.len() == 1 {
        "archivo seleccionado"
    } else {
        "archivos seleccionados"
    };
    format!(
        "{} {word} · {} · {folder}",
        selected.len(),
        format_size(bytes)
    )
}

fn button_label(selected: usize, scanning: bool) -> String {
    if scanning {
        return "Analizando…".into();
    }
    match selected {
        0 => "Recuperar".into(),
        1 => "Recuperar 1 archivo".into(),
        n => format!("Recuperar {n} archivos"),
    }
}

fn count_kinds(hits: &[Hit]) -> [u64; 6] {
    let mut counts = [0u64; 6];
    counts[0] = hits.len() as u64;
    for hit in hits {
        let slot = match hit.kind {
            Kind::Image => 1,
            Kind::Video => 2,
            Kind::Document => 3,
            Kind::Audio => 4,
            Kind::Other => 5,
        };
        counts[slot] += 1;
    }
    counts
}

fn matches(hit: &Hit, filter: &str, query: &str) -> bool {
    let kind_ok = filter == "all" || hit.kind.key() == filter;
    if !kind_ok {
        return false;
    }
    if query.is_empty() {
        return true;
    }
    hit.name.to_lowercase().contains(&query.to_lowercase())
}

fn make_item(hit: &Hit, thumb: Option<&Image>) -> FileItem {
    FileItem {
        name: hit.name.clone().into(),
        size_label: format_size(hit.size).into(),
        checked: hit.checked,
        confidence: hit.confidence.label().into(),
        level: hit.confidence.level().into(),
        has_thumb: thumb.is_some(),
        thumb: thumb.cloned().unwrap_or_default(),
    }
}

fn read_bytes(locator: &Locator, limit: u64) -> Option<Vec<u8>> {
    match locator {
        Locator::File(path) => {
            let meta = std::fs::metadata(path).ok()?;
            if meta.len() > limit {
                return None;
            }
            std::fs::read(path).ok()
        }
        Locator::Range { path, offset, len } => {
            if *len > limit {
                return None;
            }
            let mut file = std::fs::File::open(path).ok()?;
            std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(*offset)).ok()?;
            let mut buf = vec![0u8; *len as usize];
            std::io::Read::read_exact(&mut file, &mut buf).ok()?;
            Some(buf)
        }
    }
}

fn decode_views(bytes: Vec<u8>) -> Option<(u32, u32, SharedPixelBuffer<Rgba8Pixel>, SharedPixelBuffer<Rgba8Pixel>)> {
    let image = image::load_from_memory(&bytes).ok()?;
    let (w, h) = (image.width(), image.height());
    let preview = image.resize(960, 640, image::imageops::FilterType::Triangle).to_rgba8();
    let thumb = image.thumbnail(92, 72).to_rgba8();
    Some((w, h, rgba_buffer(&preview), rgba_buffer(&thumb)))
}

fn decode_thumb(bytes: &[u8]) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let image = image::load_from_memory(bytes).ok()?;
    Some(rgba_buffer(&image.thumbnail(92, 72).to_rgba8()))
}

fn rgba_buffer(image: &image::RgbaImage) -> SharedPixelBuffer<Rgba8Pixel> {
    let (w, h) = image.dimensions();
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    buffer.make_mut_bytes().copy_from_slice(image.as_raw());
    buffer
}

fn format_dims(w: u32, h: u32) -> String {
    let base = format!("{} × {}", format_count(u64::from(w)), format_count(u64::from(h)));
    match aspect(w, h) {
        Some(ratio) => format!("{base} ({ratio})"),
        None => base,
    }
}

fn aspect(w: u32, h: u32) -> Option<&'static str> {
    if w == 0 || h == 0 {
        return None;
    }
    let g = gcd(w, h);
    match (w / g, h / g) {
        (4, 3) => Some("4:3"),
        (3, 2) => Some("3:2"),
        (16, 9) => Some("16:9"),
        (3, 4) => Some("3:4"),
        (1, 1) => Some("1:1"),
        _ => None,
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}
