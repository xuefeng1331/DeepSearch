use crate::scan::{self, Drive, Kind, Progress, Tree};
use crate::treemap::{self, Map};
use iced::widget::{
    button, canvas, center, column, container, image, mouse_area, opaque, operation, pin, progress_bar, responsive, row, scrollable, space, stack,
    text, text_input,
};
use iced::{
    Alignment, Border, Color, Element, Event, Fill, FillPortion, Length, Padding, Point, Rectangle, Shadow, Size, Subscription, Task, Theme, Vector,
    clipboard, event, keyboard, mouse, window,
};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const ROW: f32 = 26.0;
const LIST: &str = "list";
const LARGEST: usize = 1000;
const MENU: Size = Size::new(200.0, 154.0);

const BG: Color = Color::from_rgb8(0x17, 0x19, 0x1e);
const PANEL: Color = Color::from_rgb8(0x1e, 0x21, 0x27);
const RAISED: Color = Color::from_rgb8(0x2a, 0x2e, 0x36);
const LINE: Color = Color::from_rgb8(0x34, 0x39, 0x43);
const INK: Color = Color::from_rgb8(0xe8, 0xea, 0xed);
const DIM: Color = Color::from_rgb8(0x9d, 0xa4, 0xaf);
const ACCENT: Color = Color::from_rgb8(0x33, 0x8c, 0xed);
const SELECTED: Color = Color::from_rgb8(0x25, 0x42, 0x63);
const DANGER: Color = Color::from_rgb8(0xc2, 0x3b, 0x3d);

/// Last pointer position. Kept outside the messages so that moving the mouse doesn't redraw everything.
static POINTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Name,
    Size,
    Files,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Folders,
    Largest,
}

#[derive(Clone, Copy)]
enum Dialog {
    Trash(u32),
    Unreadable,
}

#[derive(Clone)]
enum Message {
    PathTyped(String),
    ScanTyped,
    Scan(PathBuf),
    Choose,
    Chosen(Option<PathBuf>),
    Rescan,
    Cancel,
    Scanned(u64, Result<Option<Arc<Tree>>, String>),
    Tick,
    Drives,
    Show(Tab),
    SortBy(Sort),
    Toggle(u32),
    Click(u32),
    MapClick(u32),
    Menu(u32),
    Hover(Option<u32>),
    Scrolled(f32),
    Open(u32),
    Reveal(u32),
    CopyPath(u32),
    AskTrash(u32),
    Trash(u32),
    Trashed(u64, u32, Result<(), String>),
    AskUnreadable,
    Close,
    Key(keyboard::Key),
    Resized(Size),
    Rescaled(f32),
}

struct Running {
    path: PathBuf,
    progress: Arc<Progress>,
    started: Instant,
}

/// A scanned folder and how it is being looked at.
struct Loaded {
    tree: Arc<Tree>,
    usage: Option<(u64, u64)>,
    kinds: [u64; 8],
    largest: Vec<u32>,
    open: HashSet<u32>,
    /// visible lines of the folder list: node and depth
    rows: Vec<(u32, u16)>,
    sort: Sort,
    descending: bool,
    tab: Tab,
    selected: u32,
    map: RefCell<Option<Rc<Painted>>>,
}

struct Painted {
    map: Map,
    scale: f32,
    image: image::Handle,
    labels: canvas::Cache,
}

struct App {
    typed: String,
    drives: Vec<Drive>,
    running: Option<Running>,
    /// raised by every scan, so that late answers about an older one are recognised
    generation: u64,
    loaded: Option<Loaded>,
    hovered: Option<u32>,
    menu: Option<(u32, Point)>,
    dialog: Option<Dialog>,
    status: Option<String>,
    scroll: f32,
    list_height: std::cell::Cell<f32>,
    window: Size,
    scale: f32,
    last_click: Option<(u32, Instant)>,
}

pub fn run(start: Option<PathBuf>) -> iced::Result {
    let boot = move || {
        let mut app = App {
            typed: String::new(),
            drives: scan::drives(),
            running: None,
            generation: 0,
            loaded: None,
            hovered: None,
            menu: None,
            dialog: None,
            status: None,
            scroll: 0.0,
            list_height: std::cell::Cell::new(300.0),
            window: Size::new(1100.0, 760.0),
            scale: 1.0,
            last_click: None,
        };
        let scan = start.clone().map_or_else(Task::none, |path| app.scan(path));
        let scale = window::latest().and_then(window::scale_factor).map(Message::Rescaled);
        (app, Task::batch([scan, scale]))
    };
    iced::application(boot, App::update, App::view)
        .title(App::title)
        .theme(|_: &App| {
            Theme::custom(
                "DeepSearch",
                iced::theme::Palette { background: BG, text: INK, primary: ACCENT, success: ACCENT, warning: DANGER, danger: DANGER },
            )
        })
        .window(window::Settings {
            size: Size::new(1100.0, 760.0),
            min_size: Some(Size::new(640.0, 440.0)),
            platform_specific: window::settings::PlatformSpecific { application_id: "deepsearch".into(), ..Default::default() },
            ..Default::default()
        })
        .subscription(App::subscription)
        .run()
}

impl App {
    fn title(&self) -> String {
        match &self.loaded {
            Some(l) => format!("{} - DeepSearch", l.tree.root.display()),
            None => "DeepSearch".into(),
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let events = event::listen_with(|event, status, _| match event {
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                POINTER.store((position.x.to_bits() as u64) << 32 | position.y.to_bits() as u64, Relaxed);
                None
            }
            Event::Window(window::Event::Resized(size)) => Some(Message::Resized(size)),
            Event::Window(window::Event::Rescaled(scale)) => Some(Message::Rescaled(scale)),
            Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) if status == event::Status::Ignored => Some(Message::Key(key)),
            _ => None,
        });
        if self.running.is_some() {
            Subscription::batch([events, iced::time::every(Duration::from_millis(100)).map(|_| Message::Tick)])
        } else {
            events
        }
    }

    fn scan(&mut self, path: PathBuf) -> Task<Message> {
        self.cancel();
        self.generation += 1;
        (self.menu, self.dialog, self.status) = (None, None, None);
        self.typed = path.display().to_string();
        let (progress, generation) = (Arc::new(Progress::new()), self.generation);
        self.running = Some(Running { path: path.clone(), progress: progress.clone(), started: Instant::now() });
        blocking(move || {
            let result = scan::scan(&path, &progress).map(|t| t.map(Arc::new)).map_err(|e| format!("Couldn't scan {}: {e}", path.display()));
            Message::Scanned(generation, result)
        })
    }

    fn cancel(&mut self) {
        if let Some(running) = self.running.take() {
            running.progress.cancel.store(true, Relaxed);
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::PathTyped(path) => self.typed = path,
            Message::ScanTyped => {
                let typed = self.typed.trim();
                let path = match (typed.strip_prefix('~'), std::env::home_dir()) {
                    (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
                    _ => PathBuf::from(typed),
                };
                if !typed.is_empty() {
                    return self.scan(path);
                }
            }
            Message::Scan(path) => return self.scan(path),
            Message::Choose => {
                return Task::perform(rfd::AsyncFileDialog::new().set_title("Choose a folder to scan").pick_folder(), |folder| {
                    Message::Chosen(folder.map(|f| f.path().to_path_buf()))
                });
            }
            Message::Chosen(folder) => {
                if let Some(path) = folder {
                    return self.scan(path);
                }
            }
            Message::Rescan => {
                if let Some(l) = &self.loaded {
                    let path = l.tree.root.clone();
                    return self.scan(path);
                }
            }
            Message::Cancel => {
                self.cancel();
                self.generation += 1;
                if let Some(l) = &self.loaded {
                    self.typed = l.tree.root.display().to_string();
                }
            }
            Message::Scanned(generation, _) if generation != self.generation => {}
            Message::Scanned(_, result) => {
                self.running = None;
                match result {
                    Ok(Some(tree)) => {
                        self.typed = tree.root.display().to_string();
                        self.hovered = None;
                        self.scroll = 0.0;
                        let mut loaded = Loaded {
                            usage: scan::usage(&tree.root),
                            kinds: tree.kind_totals(),
                            largest: tree.largest_files(LARGEST),
                            tree,
                            open: HashSet::from([0]),
                            rows: Vec::new(),
                            sort: Sort::Size,
                            descending: true,
                            tab: Tab::Folders,
                            selected: 0,
                            map: RefCell::new(None),
                        };
                        loaded.list();
                        self.loaded = Some(loaded);
                    }
                    Ok(None) => {}
                    Err(e) => self.status = Some(e),
                }
            }
            Message::Tick => {}
            Message::Drives => {
                self.cancel();
                self.generation += 1;
                self.loaded = None;
                self.hovered = None;
                self.typed.clear();
                self.drives = scan::drives();
            }
            Message::Hover(node) => self.hovered = node,
            Message::Scrolled(y) => self.scroll = y,
            Message::Resized(size) => {
                self.window = size;
                self.menu = None;
            }
            Message::Rescaled(scale) => self.scale = scale,
            Message::Close => (self.menu, self.dialog) = (None, None),
            Message::AskUnreadable => self.dialog = Some(Dialog::Unreadable),
            Message::Key(key) => return self.key(key),
            Message::Trashed(generation, node, result) => match result {
                Err(e) => self.status = Some(format!("Couldn't move to Trash: {e}")),
                Ok(()) => {
                    self.status = Some("Moved to Trash. Empty the Trash to free the space.".into());
                    if generation == self.generation
                        && let Some(l) = &mut self.loaded
                    {
                        l.trashed(node);
                        self.hovered = None;
                    }
                }
            },
            // the rest is about the loaded tree
            message => return self.update_loaded(message),
        }
        Task::none()
    }

    fn update_loaded(&mut self, message: Message) -> Task<Message> {
        let Some(l) = &mut self.loaded else { return Task::none() };
        match message {
            Message::Show(tab) => {
                l.tab = tab;
                self.scroll = 0.0;
                return operation::scroll_to(LIST, scrollable::AbsoluteOffset { x: 0.0, y: 0.0 });
            }
            Message::SortBy(sort) => {
                l.descending = if l.sort == sort { !l.descending } else { sort != Sort::Name };
                l.sort = sort;
                l.list();
            }
            Message::Toggle(node) => l.toggle(node),
            Message::Click(node) => {
                l.selected = node;
                self.status = None;
                let double = self.last_click.take().is_some_and(|(n, at)| n == node && at.elapsed() < Duration::from_millis(400));
                if !double {
                    self.last_click = Some((node, Instant::now()));
                } else if l.tree.nodes[node as usize].is_dir {
                    l.toggle(node);
                } else {
                    return self.update_loaded(Message::Open(node));
                }
            }
            Message::MapClick(node) => {
                l.tab = Tab::Folders;
                l.selected = node;
                l.reveal(node);
                self.status = None;
                return self.show_selected();
            }
            Message::Menu(node) => {
                l.selected = node;
                let at = POINTER.load(Relaxed);
                let (x, y) = (f32::from_bits((at >> 32) as u32), f32::from_bits(at as u32));
                self.menu = Some((node, Point::new(x.min(self.window.width - MENU.width - 4.0).max(0.0), y.min(self.window.height - MENU.height - 4.0).max(0.0))));
            }
            Message::Open(node) => {
                self.menu = None;
                let path = l.tree.path(node);
                return run_quietly("xdg-open", vec![path.into()]);
            }
            Message::Reveal(node) => {
                self.menu = None;
                return reveal(l.tree.path(node));
            }
            Message::CopyPath(node) => {
                self.menu = None;
                self.status = Some("Path copied".into());
                return clipboard::write(l.tree.path(node).display().to_string());
            }
            Message::AskTrash(node) => {
                self.menu = None;
                // the scanned folder itself stays
                if node != 0 {
                    self.dialog = Some(Dialog::Trash(node));
                }
            }
            Message::Trash(node) => {
                self.dialog = None;
                self.status = Some("Moving to Trash…".into());
                let (path, generation) = (l.tree.path(node), self.generation);
                return blocking(move || Message::Trashed(generation, node, command("gio", &["trash".into(), "--".into(), path.into()])));
            }
            _ => {}
        }
        Task::none()
    }

    fn key(&mut self, key: keyboard::Key) -> Task<Message> {
        use keyboard::key::Named;
        let keyboard::Key::Named(key) = key else { return Task::none() };
        if key == Named::Escape {
            if self.running.is_some() {
                return self.update(Message::Cancel);
            }
            return self.update(Message::Close);
        }
        if self.running.is_some() || self.menu.is_some() || self.dialog.is_some() {
            return Task::none();
        }
        let Some(l) = &mut self.loaded else { return Task::none() };
        let lines = l.lines();
        let at = (0..lines).find(|&i| l.line(i).0 == l.selected);
        let page = (self.list_height.get() / ROW) as usize;
        let selected = l.selected;
        let node = &l.tree.nodes[selected as usize];
        let target = match key {
            Named::F5 => return self.update(Message::Rescan),
            Named::Delete => return self.update(Message::AskTrash(selected)),
            Named::Enter if node.is_dir => return self.update(Message::Toggle(selected)),
            Named::Enter => return self.update(Message::Open(selected)),
            Named::ArrowRight if l.tab == Tab::Folders && node.is_dir && !l.open.contains(&l.selected) => {
                return self.update(Message::Toggle(selected));
            }
            Named::ArrowLeft if l.tab == Tab::Folders => {
                if l.open.contains(&l.selected) {
                    return self.update(Message::Toggle(selected));
                }
                l.selected = node.parent;
                return self.show_selected();
            }
            Named::ArrowDown => at.map_or(0, |i| i + 1),
            Named::ArrowUp => at.map_or(0, |i| i.saturating_sub(1)),
            Named::PageDown => at.map_or(0, |i| i + page),
            Named::PageUp => at.map_or(0, |i| i.saturating_sub(page)),
            Named::Home => 0,
            Named::End => lines,
            _ => return Task::none(),
        };
        if lines > 0 {
            l.selected = l.line(target.min(lines - 1)).0;
        }
        self.show_selected()
    }

    /// Scrolls just enough to have the selected line in view.
    fn show_selected(&mut self) -> Task<Message> {
        let Some(l) = &self.loaded else { return Task::none() };
        let Some(line) = (0..l.lines()).find(|&i| l.line(i).0 == l.selected) else { return Task::none() };
        let (top, height) = (line as f32 * ROW, self.list_height.get());
        if top < self.scroll {
            self.scroll = top;
        } else if top + ROW > self.scroll + height {
            self.scroll = top + ROW - height;
        } else {
            return Task::none();
        }
        operation::scroll_to(LIST, scrollable::AbsoluteOffset { x: 0.0, y: self.scroll })
    }

    fn view(&self) -> Element<'_, Message> {
        let body = match (&self.running, &self.loaded) {
            (Some(running), _) => self.view_running(running),
            (None, Some(l)) => self.view_loaded(l),
            (None, None) => self.view_start(),
        };
        let mut layers = stack![column![self.view_toolbar(), body, self.view_status()]].width(Fill).height(Fill);
        if let (Some((node, at)), Some(l)) = (self.menu, &self.loaded) {
            layers = layers.push(opaque(mouse_area(space().width(Fill).height(Fill)).on_press(Message::Close).on_right_press(Message::Close)));
            layers = layers.push(pin(opaque(view_menu(l, node))).position(at));
        }
        if let (Some(dialog), Some(l)) = (self.dialog, &self.loaded) {
            let shade = container(center(opaque(view_dialog(l, dialog)))).style(|_| container::background(Color::from_rgba8(0, 0, 0, 0.6)));
            layers = layers.push(opaque(mouse_area(shade).on_press(Message::Close)));
        }
        layers.into()
    }

    fn view_toolbar(&self) -> Element<'_, Message> {
        let input = text_input("Type a folder path and press Enter", &self.typed)
            .on_input(Message::PathTyped)
            .on_submit(Message::ScanTyped)
            .size(14)
            .padding([7, 10])
            .style(|_, status| text_input::Style {
                background: PANEL.into(),
                border: Border { color: if matches!(status, text_input::Status::Focused { .. }) { ACCENT } else { LINE }, width: 1.0, radius: 6.0.into() },
                icon: DIM,
                placeholder: DIM,
                value: INK,
                selection: SELECTED,
            });
        let idle = self.running.is_none();
        let mut bar = row![].spacing(8).padding(10).align_y(Alignment::Center);
        if self.loaded.is_some() && idle {
            bar = bar.push(tool("Drives", Message::Drives));
        }
        bar = bar.push(input).push(tool("Choose folder…", Message::Choose));
        if self.loaded.is_some() && idle {
            bar = bar.push(tool("Rescan", Message::Rescan));
        }
        bar.into()
    }

    fn view_start(&self) -> Element<'_, Message> {
        let place = |name: String, detail: String, used: Option<(u64, u64)>, path: PathBuf| {
            let mut content = column![row![text(name).size(15), space().width(Fill), text(detail).size(13).color(DIM)]].spacing(8);
            if let Some((used, total)) = used {
                content = content.push(progress_bar(0.0..=total as f32, used as f32).girth(6));
            }
            button(content).width(Fill).padding(14).style(|_, status| flat(PANEL, status, 8.0)).on_press(Message::Scan(path))
        };
        let mut list = column![text("What do you want to scan?").size(20), space().height(6)].spacing(10).max_width(560);
        if let Some(home) = std::env::home_dir() {
            list = list.push(place("Home folder".into(), home.display().to_string(), None, home));
        }
        for d in &self.drives {
            list = list.push(place(
                d.path.display().to_string(),
                format!("{} used of {} · {} · {}", bytes(d.used), bytes(d.total), d.fstype, d.source),
                Some((d.used, d.total)),
                d.path.clone(),
            ));
        }
        scrollable(container(list).center_x(Fill).padding(40)).height(Fill).into()
    }

    fn view_running(&self, running: &Running) -> Element<'_, Message> {
        let (files, size) = (running.progress.files.load(Relaxed), running.progress.bytes.load(Relaxed));
        center(
            column![
                text(format!("Scanning {}", running.path.display())).size(18),
                text(format!("{} files · {} · {:.0} s", thousands(files), bytes(size), running.started.elapsed().as_secs_f32())).color(DIM).size(14),
                tool("Cancel", Message::Cancel),
            ]
            .spacing(14)
            .align_x(Alignment::Center),
        )
        .padding(20)
        .into()
    }

    fn view_loaded<'a>(&'a self, l: &'a Loaded) -> Element<'a, Message> {
        let root = &l.tree.nodes[0];
        let mut summary = row![
            tab("Folders", l.tab == Tab::Folders, Message::Show(Tab::Folders)),
            tab("Largest files", l.tab == Tab::Largest, Message::Show(Tab::Largest)),
            space().width(Fill),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        if !l.tree.unreadable.is_empty() {
            let label = match l.tree.unreadable.len() {
                1 => "1 folder couldn't be read".into(),
                n => format!("{} folders couldn't be read", thousands(n as u64)),
            };
            summary = summary.push(tool(label, Message::AskUnreadable)).push(space().width(8));
        }
        let mut totals = format!("{} in {} files", bytes(root.size), thousands(root.files as u64));
        if let Some((used, total)) = l.usage {
            totals += &format!("  ·  drive: {} used of {}", bytes(used), bytes(total));
        }
        summary = summary.push(text(totals).size(13).color(DIM));

        let list = container(column![self.view_header(l), self.view_list(l)])
            .style(|_| container::Style { background: Some(PANEL.into()), border: Border { color: LINE, width: 1.0, radius: 6.0.into() }, ..Default::default() })
            .padding(1)
            .height(FillPortion(11));

        let legend = row(Kind::ALL.into_iter().filter(|k| l.kinds[*k as usize] > 0).map(|k| {
            row![swatch(k), text(k.label()).size(12), text(bytes(l.kinds[k as usize])).size(12).color(DIM)].spacing(5).align_y(Alignment::Center).into()
        }))
        .spacing(16)
        .wrap();

        let map = responsive(move |size| self.view_map(l, size)).height(FillPortion(9));
        column![summary, list, legend, map].spacing(8).padding(Padding { left: 10.0, right: 10.0, ..Padding::ZERO }).height(Fill).into()
    }

    fn view_header<'a>(&self, l: &Loaded) -> Element<'a, Message> {
        let head = |label: &str, sort: Sort, width: Length, right: bool| {
            let arrow = match (l.tab == Tab::Folders && l.sort == sort, l.descending) {
                (false, _) => "",
                (true, true) => " ▾",
                (true, false) => " ▴",
            };
            let label = text(format!("{label}{arrow}")).size(12).width(Fill).align_x(if right { Alignment::End } else { Alignment::Start });
            button(label)
                .width(width)
                .padding([6, 8])
                .style(|_, status| button::Style { text_color: DIM, ..flat(PANEL, status, 4.0) })
                .on_press_maybe((l.tab == Tab::Folders).then_some(Message::SortBy(sort)))
        };
        let share = if l.tab == Tab::Folders { "Share of folder" } else { "Share of total" };
        row![
            head("Name", Sort::Name, Fill, false),
            text(share).size(12).color(DIM).width(170),
            head("Size", Sort::Size, 100.0.into(), true),
            head("Files", Sort::Files, 90.0.into(), true),
            space().width(12),
        ]
        .align_y(Alignment::Center)
        .into()
    }

    /// Only the lines in view become widgets; the others are empty space above and below.
    fn view_list<'a>(&'a self, l: &'a Loaded) -> Element<'a, Message> {
        responsive(move |size| {
            self.list_height.set(size.height);
            let lines = l.lines();
            let fit = (size.height / ROW) as usize + 2;
            // the list may have become shorter than where it was scrolled to
            let first = ((self.scroll / ROW) as usize).min(lines.saturating_sub(fit - 1));
            let last = (first + fit).min(lines);
            let shown = (first..last).map(|i| view_row(l, i));
            scrollable(column![
                space().height(first as f32 * ROW),
                column(shown),
                space().height((lines - last) as f32 * ROW),
            ])
            .id(LIST)
            .width(Fill)
            .height(Fill)
            .on_scroll(|v| Message::Scrolled(v.absolute_offset().y))
            .into()
        })
        .into()
    }

    fn view_map<'a>(&self, l: &'a Loaded, size: Size) -> Element<'a, Message> {
        let (width, height) = ((size.width * self.scale).round() as u32, (size.height * self.scale).round() as u32);
        if width == 0 || height == 0 {
            return space().into();
        }
        if l.tree.nodes[0].size == 0 {
            return center(text("Nothing here takes up space").color(DIM)).into();
        }
        let mut cached = l.map.borrow_mut();
        let painted = match &*cached {
            Some(p) if (p.map.width, p.map.height, p.scale) == (width, height, self.scale) => p.clone(),
            _ => {
                let map = Map::new(&l.tree, width, height, self.scale);
                let image = image::Handle::from_rgba(width, height, map.paint());
                cached.insert(Rc::new(Painted { map, scale: self.scale, image, labels: canvas::Cache::new() })).clone()
            }
        };
        let picture = image(painted.image.clone()).width(Fill).height(Fill).content_fit(iced::ContentFit::Fill).filter_method(image::FilterMethod::Nearest);
        stack![picture, canvas(MapOverlay { tree: &l.tree, painted, selected: l.selected }).width(Fill).height(Fill)].into()
    }

    fn view_status(&self) -> Element<'_, Message> {
        let mut line = self.status.clone().unwrap_or_default();
        let mut right = String::new();
        if let (Some(l), None) = (&self.loaded, &self.running) {
            if line.is_empty() || self.hovered.is_some() {
                let node = self.hovered.unwrap_or(l.selected);
                line = format!("{}  ·  {}", bytes(l.tree.nodes[node as usize].size), l.tree.path(node).display());
            }
            right = format!("Scanned in {:.1} s", l.tree.took.as_secs_f32());
        }
        row![
            container(text(line).size(12).color(DIM).wrapping(text::Wrapping::None)).width(Fill).clip(true),
            text(right).size(12).color(DIM)
        ]
        .spacing(12)
        .padding([7, 12])
        .into()
    }
}

impl Loaded {
    fn lines(&self) -> usize {
        if self.tab == Tab::Folders { self.rows.len() } else { self.largest.len() }
    }

    fn line(&self, i: usize) -> (u32, u16) {
        if self.tab == Tab::Folders { self.rows[i] } else { (self.largest[i], 0) }
    }

    fn toggle(&mut self, node: u32) {
        if !self.open.remove(&node) {
            self.open.insert(node);
        }
        self.list();
    }

    /// Opens every folder around `node`.
    fn reveal(&mut self, node: u32) {
        let mut at = node;
        while at != 0 {
            at = self.tree.nodes[at as usize].parent;
            self.open.insert(at);
        }
        self.list();
    }

    /// Rebuilds the visible lines.
    fn list(&mut self) {
        self.rows.clear();
        let mut todo = vec![(0, 0)];
        while let Some((node, depth)) = todo.pop() {
            self.rows.push((node, depth));
            if self.open.contains(&node) {
                let mut children = self.tree.children(node);
                match self.sort {
                    Sort::Size => {}
                    Sort::Files => children.sort_by_key(|&c| std::cmp::Reverse(self.tree.nodes[c as usize].files)),
                    Sort::Name => children.sort_by_cached_key(|&c| std::cmp::Reverse(self.tree.name(c).to_lowercase())),
                }
                // the stack hands them out last first
                if self.descending {
                    children.reverse();
                }
                todo.extend(children.into_iter().map(|c| (c, depth + 1)));
            }
        }
    }

    fn trashed(&mut self, node: u32) {
        let parent = self.tree.nodes[node as usize].parent;
        Arc::make_mut(&mut self.tree).remove(node);
        if self.tree.nodes[self.selected as usize].gone {
            self.selected = parent;
        }
        self.kinds = self.tree.kind_totals();
        self.largest = self.tree.largest_files(LARGEST);
        self.map.replace(None);
        self.list();
    }
}

fn view_row(l: &Loaded, i: usize) -> Element<'_, Message> {
    let (n, depth) = l.line(i);
    let node = &l.tree.nodes[n as usize];
    let folders = l.tab == Tab::Folders;
    let whole = l.tree.nodes[if folders { node.parent as usize } else { 0 }].size;
    let share = if whole == 0 { 0.0 } else { node.size as f32 / whole as f32 };

    let mark: Element<_> = if node.is_dir {
        let arrow = if l.open.contains(&n) { "▾" } else { "▸" };
        button(center(text(arrow).size(14).line_height(1.0))).width(20).height(Fill).padding(0).style(|_, status| flat(Color::TRANSPARENT, status, 4.0)).on_press(Message::Toggle(n)).into()
    } else {
        container(swatch(node.kind)).center_x(20).into()
    };
    let name = if n == 0 {
        l.tree.root.display().to_string()
    } else if folders {
        l.tree.name(n).into_owned()
    } else {
        l.tree.path(n).strip_prefix(&l.tree.root).unwrap_or(Path::new("")).display().to_string()
    };
    // names may hold line breaks
    let name = name.replace(char::is_control, "�");
    // deep folders stop moving right, so their names stay visible
    let indent = depth.min(16) as f32 * 16.0;
    let bar = container(container(space()).width(110.0 * share).height(6).style(|_| container::Style {
        background: Some(ACCENT.into()),
        border: iced::border::rounded(3),
        ..Default::default()
    }))
    .width(110)
    .height(6)
    .style(|_| container::Style { background: Some(RAISED.into()), border: iced::border::rounded(3), ..Default::default() });
    let line = row![
        space().width(indent + 4.0),
        mark,
        container(text(name).size(13).wrapping(text::Wrapping::None)).width(Fill).padding([0, 6]).clip(true),
        row![bar, text(format!("{:.1}%", share * 100.0)).size(12).color(DIM).width(Fill).align_x(Alignment::End)].width(162).align_y(Alignment::Center),
        text(bytes(node.size)).size(13).width(108).align_x(Alignment::End).wrapping(text::Wrapping::None),
        text(if node.is_dir { thousands(node.files as u64) } else { String::new() }).size(13).color(DIM).width(90).align_x(Alignment::End),
        space().width(20),
    ]
    .align_y(Alignment::Center)
    .height(Fill);
    let background = if n == l.selected { SELECTED } else { Color::TRANSPARENT };
    mouse_area(button(line).padding(0).height(ROW).style(move |_, status| flat(background, status, 0.0)).on_press(Message::Click(n)))
        .on_right_press(Message::Menu(n))
        .into()
}

fn view_menu(l: &Loaded, node: u32) -> Element<'_, Message> {
    let item = |label, message| {
        button(text(label).size(13)).width(Fill).padding([8, 12]).style(|_, status| flat(RAISED, status, 4.0)).on_press_maybe(message)
    };
    container(column![
        item(if l.tree.nodes[node as usize].is_dir { "Open folder" } else { "Open file" }, Some(Message::Open(node))),
        item("Show in file manager", Some(Message::Reveal(node))),
        item("Copy path", Some(Message::CopyPath(node))),
        item("Move to Trash…", (node != 0).then_some(Message::AskTrash(node))),
    ])
    .width(MENU.width)
    .padding(4)
    .style(|_| popup(6.0))
    .into()
}

fn view_dialog(l: &Loaded, dialog: Dialog) -> Element<'_, Message> {
    let content = match dialog {
        Dialog::Trash(n) => {
            let node = &l.tree.nodes[n as usize];
            let what = if node.is_dir { format!("this folder and its {} files", thousands(node.files as u64)) } else { "this file".into() };
            column![
                text(format!("Move {what} to Trash?")).size(17),
                text(l.tree.path(n).display().to_string()).size(13).color(DIM).wrapping(text::Wrapping::WordOrGlyph),
                text(format!("{}. You can restore it until the Trash is emptied.", bytes(node.size))).size(13),
                row![
                    space().width(Fill),
                    tool("Cancel", Message::Close),
                    button(text("Move to Trash").size(13)).padding([7, 14]).style(|_, status| flat(DANGER, status, 6.0)).on_press(Message::Trash(n))
                ]
                .spacing(8),
            ]
        }
        Dialog::Unreadable => {
            const MAX: usize = 500;
            let all = &l.tree.unreadable;
            let mut paths: Vec<String> = all.iter().take(MAX).map(|p| p.display().to_string()).collect();
            if all.len() > MAX {
                paths.push(format!("… and {} more", thousands((all.len() - MAX) as u64)));
            }
            column![
                text("Folders that couldn't be read").size(17),
                text("Usually they belong to the system or another user. Their size is missing from the totals.").size(13),
                container(scrollable(text(paths.join("\n")).size(12).color(DIM).width(Fill))).max_height(320),
                row![space().width(Fill), tool("Close", Message::Close)],
            ]
        }
    };
    container(content.spacing(14)).padding(20).max_width(520).style(|_| popup(10.0)).into()
}

struct MapOverlay<'a> {
    tree: &'a Tree,
    painted: Rc<Painted>,
    selected: u32,
}

impl MapOverlay<'_> {
    fn at(&self, bounds: Rectangle, cursor: mouse::Cursor) -> Option<u32> {
        let p = cursor.position_in(bounds)?;
        self.painted.map.hit(p.x * self.painted.scale, p.y * self.painted.scale)
    }

    fn rect(&self, a: treemap::Area) -> Rectangle {
        let s = self.painted.scale;
        Rectangle { x: a.x / s, y: a.y / s, width: a.w / s, height: a.h / s }
    }
}

impl canvas::Program<Message> for MapOverlay<'_> {
    type State = Option<u32>;

    fn update(&self, hovered: &mut Option<u32>, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<canvas::Action<Message>> {
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) => {
                let now = self.at(bounds, cursor);
                (now != *hovered).then(|| {
                    *hovered = now;
                    canvas::Action::publish(Message::Hover(now))
                })
            }
            Event::Mouse(mouse::Event::ButtonPressed(button)) => {
                let node = self.at(bounds, cursor)?;
                match button {
                    mouse::Button::Left => Some(canvas::Action::publish(Message::MapClick(node)).and_capture()),
                    mouse::Button::Right => Some(canvas::Action::publish(Message::Menu(node)).and_capture()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn draw(&self, hovered: &Option<u32>, renderer: &iced::Renderer, _: &Theme, bounds: Rectangle, _: mouse::Cursor) -> Vec<canvas::Geometry> {
        let labels = self.painted.labels.draw(renderer, bounds.size(), |frame| {
            let mut label = |node: u32, area: Rectangle, height: f32, color: Color| {
                let content = fitted(&self.tree.name(node), area.width - 10.0, 11.0);
                if !content.is_empty() {
                    frame.fill_text(canvas::Text {
                        content,
                        position: Point::new(area.x + 5.0, area.y + height / 2.0),
                        color,
                        size: 11.0.into(),
                        align_y: iced::alignment::Vertical::Center,
                        shaping: text::Shaping::Advanced,
                        ..Default::default()
                    });
                }
            };
            for f in self.painted.map.folders.iter().filter(|f| f.title > 0.0) {
                label(f.node, self.rect(f.area), f.title / self.painted.scale, INK);
            }
            for b in &self.painted.map.blocks {
                let area = self.rect(b.area);
                if area.width >= 60.0 && area.height >= 20.0 {
                    label(b.node, area, 20.0, Color::from_rgb8(0x0c, 0x0e, 0x12));
                }
            }
        });
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let mut outline = |node: u32, color: Color, width: f32| {
            if let Some(area) = self.painted.map.find(self.tree, node) {
                let area = self.rect(area).shrink(width / 2.0);
                frame.stroke_rectangle(area.position(), area.size(), canvas::Stroke::default().with_color(color).with_width(width));
            }
        };
        if let Some(node) = hovered.filter(|n| !self.tree.nodes[*n as usize].gone) {
            outline(node, Color::from_rgba(1.0, 1.0, 1.0, 0.7), 1.0);
        }
        if self.selected != 0 {
            outline(self.selected, Color::WHITE, 2.0);
        }
        vec![labels, frame.into_geometry()]
    }

    fn mouse_interaction(&self, _: &Option<u32>, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if cursor.is_over(bounds) { mouse::Interaction::Pointer } else { mouse::Interaction::default() }
    }
}

/// `name` cut with "…" to stay inside `width`; canvas text isn't clipped, so widths are guessed on the wide side.
fn fitted(name: &str, width: f32, size: f32) -> String {
    let wide = |c: char| if c.is_ascii() { if "mwMW@%".contains(c) || c.is_ascii_uppercase() { 0.9 } else { 0.6 } } else { 1.05 } * size;
    let clean = |c: char| if c.is_control() { '�' } else { c };
    if name.chars().map(wide).sum::<f32>() <= width {
        return name.chars().map(clean).collect();
    }
    let mut used = size;
    let cut: String = name.chars().map(clean).take_while(|&c| { used += wide(c); used <= width }).collect();
    if cut.chars().count() < 3 { String::new() } else { format!("{}…", cut.trim_end()) }
}

fn swatch<'a>(kind: Kind) -> Element<'a, Message> {
    let [r, g, b] = treemap::color(kind);
    container(space())
        .width(10)
        .height(10)
        .style(move |_| container::Style { background: Some(Color::from_rgb8(r, g, b).into()), border: iced::border::rounded(2), ..Default::default() })
        .into()
}

fn tool<'a>(label: impl text::IntoFragment<'a>, message: Message) -> Element<'a, Message> {
    button(text(label).size(13)).padding([7, 12]).style(|_, status| flat(RAISED, status, 6.0)).on_press(message).into()
}

fn tab(label: &str, active: bool, message: Message) -> Element<'_, Message> {
    button(text(label).size(13))
        .padding([7, 12])
        .style(move |_, status| button::Style { text_color: if active { INK } else { DIM }, ..flat(if active { RAISED } else { Color::TRANSPARENT }, status, 6.0) })
        .on_press(message)
        .into()
}

fn flat(background: Color, status: button::Status, radius: f32) -> button::Style {
    let lift = match status {
        button::Status::Hovered => 0.07,
        button::Status::Pressed => 0.12,
        _ => 0.0,
    };
    let mix = |c: f32| c + (1.0 - c) * lift;
    let background = if background.a == 0.0 {
        Color::from_rgba(1.0, 1.0, 1.0, lift)
    } else {
        Color::from_rgb(mix(background.r), mix(background.g), mix(background.b))
    };
    let text_color = if status == button::Status::Disabled { DIM } else { INK };
    button::Style { background: Some(background.into()), text_color, border: iced::border::rounded(radius), ..Default::default() }
}

fn popup(radius: f32) -> container::Style {
    container::Style {
        background: Some(RAISED.into()),
        border: Border { color: LINE, width: 1.0, radius: radius.into() },
        shadow: Shadow { color: Color::from_rgba8(0, 0, 0, 0.5), offset: Vector::new(0.0, 4.0), blur_radius: 16.0 },
        ..Default::default()
    }
}

/// Runs `work` on its own thread, away from the interface.
fn blocking(work: impl FnOnce() -> Message + Send + 'static) -> Task<Message> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || tx.send(work()));
    Task::future(rx).then(|sent| sent.map_or_else(|_| Task::none(), Task::done))
}

fn command(program: &str, args: &[std::ffi::OsString]) -> Result<(), String> {
    let out = Command::new(program).args(args).stdin(Stdio::null()).output().map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

fn run_quietly(program: &'static str, args: Vec<std::ffi::OsString>) -> Task<Message> {
    std::thread::spawn(move || {
        if let Err(e) = command(program, &args) {
            eprintln!("deepsearch: {e}");
        }
    });
    Task::none()
}

/// Asks the file manager to select the file; opens the folder around it when no file manager answers.
fn reveal(path: PathBuf) -> Task<Message> {
    std::thread::spawn(move || {
        let show: Vec<std::ffi::OsString> = [
            "call", "--session", "--dest", "org.freedesktop.FileManager1", "--object-path", "/org/freedesktop/FileManager1", "--method",
            "org.freedesktop.FileManager1.ShowItems",
        ]
        .iter()
        .map(Into::into)
        .chain([format!("['{}']", file_uri(&path)).into(), "".into()])
        .collect();
        if command("gdbus", &show).is_err()
            && let Err(e) = command("xdg-open", &[path.parent().unwrap_or(&path).into()])
        {
            eprintln!("deepsearch: {e}");
        }
    });
    Task::none()
}

fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            uri.push(b as char);
        } else {
            uri += &format!("%{b:02X}");
        }
    }
    uri
}

fn bytes(n: u64) -> String {
    let mut value = n as f64;
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if value < 1000.0 {
            return if unit == "B" { format!("{n} B") } else { format!("{value:.1} {unit}") };
        }
        value /= 1024.0;
    }
    format!("{value:.2} TiB")
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(1023), "1.0 KiB");
        assert_eq!(bytes(3 << 40), "3.00 TiB");
        assert_eq!(file_uri(Path::new("/a b/é'")), "file:///a%20b/%C3%A9%27");
        assert_eq!(fitted("a.txt", 60.0, 11.0), "a.txt");
        assert_eq!(fitted("a very long name.txt", 60.0, 11.0), "a very…");
        assert_eq!(fitted("long name", 20.0, 11.0), "");
    }
}
