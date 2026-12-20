//! 原生窗口应用：按原 `desktop/desktop_app.py` 的尺寸、配色与五个页面的操作逻辑还原。
//!
//! 左侧导航（概览 / 配置 / FMAA / 运行日志 / 关于）+ 右侧页面 + 底部状态栏；
//! 绘制在 `paint` 模块，本模块负责状态、输入、后台任务与所有按钮操作。

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_yaml::{Mapping, Value};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{InvalidateRect, HDC};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetKeyState};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::desktop::preferences::{self, Settings};
use crate::desktop::updater::{self, UpdateInfo, UpdateResult};
use crate::desktop::{academic_calendar, app as core_app, autostart, config_store, task_scheduler};
use crate::fmaa;
use crate::login::{LoginError, LoginFlow};
use crate::schedule::{now_cn, weekday_cn, Slot};
use crate::value::{get_path, set_path, yaml_to_text, yaml_to_text_trim};

use super::gfx::{pt_px, wide, Gfx};
use super::theme::{Palette, DARK, LIGHT};

pub(super) const SIDEBAR_W: i32 = 140;
pub(super) const CONTENT_PAD_X: i32 = 16;
pub(super) const CONTENT_PAD_Y: i32 = 12;
pub(super) const STATUS_H: i32 = 22;
pub(super) const HEADER_H: i32 = 42;
pub(super) const CONFIG_LABEL_WIDTH: i32 = 116;

pub(super) const DESKTOP_VERSION: &str = "2.6.3";
pub(super) const REPO_URL: &str = "https://github.com/Mahiroa/fzu-auto-checkin";
pub(super) const AMAP_PICKER_URL: &str = "https://lbs.amap.com/tools/picker";
pub(super) const FMAA_TIMING_IDLE: &str = "—";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Overview,
    Config,
    Fmaa,
    Logs,
    About,
}

impl Page {
    pub const ALL: [Page; 5] = [Page::Overview, Page::Config, Page::Fmaa, Page::Logs, Page::About];

    pub fn index(self) -> usize {
        match self {
            Page::Overview => 0,
            Page::Config => 1,
            Page::Fmaa => 2,
            Page::Logs => 3,
            Page::About => 4,
        }
    }

    pub fn from_settings(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "config" => Page::Config,
            "fmaa" => Page::Fmaa,
            "logs" => Page::Logs,
            "about" => Page::About,
            _ => Page::Overview,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Page::Overview => "概览",
            Page::Config => "配置",
            Page::Fmaa => "FMAA",
            Page::Logs => "运行日志",
            Page::About => "关于",
        }
    }

    pub fn nav_icon(self) -> &'static str {
        match self {
            Page::Overview => "\u{e80f}",
            Page::Config => "\u{e713}",
            Page::Fmaa => "\u{e7f4}",
            Page::Logs => "\u{e9f9}",
            Page::About => "\u{e946}",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

/// 日志页每一行的字符边界偏移，用于鼠标选择与横向滚动。
#[derive(Clone, Debug)]
pub(super) struct LogLineMetric {
    pub idx: usize,
    pub offsets: Vec<i32>,
}

#[derive(Clone, Debug)]
pub(super) struct LogMetrics {
    pub rect: Rect,
    pub line_h: i32,
    pub scroll_x: i32,
    pub lines: Vec<LogLineMetric>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LogPos {
    pub line: usize,
    pub col: usize,
}

fn log_line_display(line: &LogLine) -> String {
    format!("{}{}", line.time, line.text)
}

/// YAML 编辑器每一行的字符边界偏移（逻辑像素），用于点击定位与选区绘制。
#[derive(Clone, Debug)]
pub(super) struct RawMetrics {
    pub rect: Rect,
    pub line_h: i32,
    pub scroll: i32,
    /// 每行：(该行首字符在全文中的字符下标, 每个字符边界相对文本起点的 x 偏移)
    pub lines: Vec<(usize, Vec<i32>)>,
}

fn nearest_offset(offsets: &[i32], x: i32) -> usize {
    if offsets.is_empty() {
        return 0;
    }
    let mut idx = 0usize;
    for (i, &off) in offsets.iter().enumerate() {
        if off <= x {
            idx = i;
        } else {
            break;
        }
    }
    if idx + 1 < offsets.len() {
        let mid = (offsets[idx] + offsets[idx + 1]) / 2;
        if x > mid {
            idx += 1;
        }
    }
    idx
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum LocCol {
    Long,
    Lat,
    Weight,
    Place,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum VacCol {
    Name,
    Start,
    End,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Field {
    Token,
    Username,
    Password,
    Phone,
    Longitude,
    Latitude,
    ActualLocation,
    JitterM,
    WindowStart,
    WindowEnd,
    NewTime,
    TimeJitter,
    MaxWait,
    Tolerance,
    NotifyKey,
    FmaaAddress,
    FmaaInstance,
    FmaaAdb,
    FmaaMumu,
    Loc(usize, LocCol),
    Vac(usize, VacCol),
    Raw,
    SmsPhone,
    SmsCode,
    Opacity,
}

impl Field {
    pub fn secret(self) -> bool {
        matches!(self, Field::Token | Field::Password | Field::Phone | Field::NotifyKey)
    }
}

#[derive(Clone, Default)]
pub struct LocRow {
    pub long: String,
    pub lat: String,
    pub weight: String,
    pub place: String,
}

impl LocRow {
    pub fn is_empty(&self) -> bool {
        self.long.trim().is_empty()
            && self.lat.trim().is_empty()
            && self.weight.trim().is_empty()
            && self.place.trim().is_empty()
    }
}

#[derive(Clone, Default)]
pub struct VacRow {
    pub name: String,
    pub start: String,
    pub end: String,
}

#[derive(Clone)]
pub struct Form {
    pub token: String,
    pub username: String,
    pub password: String,
    pub phone: String,
    pub longitude: String,
    pub latitude: String,
    pub actual_location: String,
    pub jitter_m: String,
    pub window_start: String,
    pub window_end: String,
    pub new_time: String,
    pub time_jitter: String,
    pub max_wait: String,
    pub tolerance: String,
    pub notify_key: String,
    pub fmaa_mode: String,
    pub fmaa_login: String,
    pub fmaa_address: String,
    pub fmaa_instance: String,
    pub fmaa_adb: String,
    pub fmaa_mumu: String,
    pub locs: Vec<LocRow>,
    pub vacs: Vec<VacRow>,
    pub times: Vec<String>,
    pub sms_phone: String,
    pub sms_code: String,
    pub opacity: String,
}

impl Default for Form {
    fn default() -> Self {
        Form {
            token: String::new(),
            username: String::new(),
            password: String::new(),
            phone: String::new(),
            longitude: String::new(),
            latitude: String::new(),
            actual_location: String::new(),
            jitter_m: String::new(),
            window_start: "21:00".into(),
            window_end: "23:59".into(),
            new_time: "21:35".into(),
            time_jitter: "0".into(),
            max_wait: "12".into(),
            tolerance: "5".into(),
            notify_key: String::new(),
            fmaa_mode: "disabled".into(),
            fmaa_login: "quick".into(),
            fmaa_address: String::new(),
            fmaa_instance: "1".into(),
            fmaa_adb: String::new(),
            fmaa_mumu: String::new(),
            locs: Vec::new(),
            vacs: Vec::new(),
            times: vec!["21:35".into()],
            sms_phone: String::new(),
            sms_code: String::new(),
            opacity: "1.00".into(),
        }
    }
}

impl Form {
    pub fn field(&self, f: Field) -> Option<&String> {
        Some(match f {
            Field::Token => &self.token,
            Field::Username => &self.username,
            Field::Password => &self.password,
            Field::Phone => &self.phone,
            Field::Longitude => &self.longitude,
            Field::Latitude => &self.latitude,
            Field::ActualLocation => &self.actual_location,
            Field::JitterM => &self.jitter_m,
            Field::WindowStart => &self.window_start,
            Field::WindowEnd => &self.window_end,
            Field::NewTime => &self.new_time,
            Field::TimeJitter => &self.time_jitter,
            Field::MaxWait => &self.max_wait,
            Field::Tolerance => &self.tolerance,
            Field::NotifyKey => &self.notify_key,
            Field::FmaaAddress => &self.fmaa_address,
            Field::FmaaInstance => &self.fmaa_instance,
            Field::FmaaAdb => &self.fmaa_adb,
            Field::FmaaMumu => &self.fmaa_mumu,
            Field::Opacity => &self.opacity,
            Field::SmsPhone => &self.sms_phone,
            Field::SmsCode => &self.sms_code,
            Field::Loc(i, c) => {
                let r = self.locs.get(i)?;
                match c {
                    LocCol::Long => &r.long,
                    LocCol::Lat => &r.lat,
                    LocCol::Weight => &r.weight,
                    LocCol::Place => &r.place,
                }
            }
            Field::Vac(i, c) => {
                let r = self.vacs.get(i)?;
                match c {
                    VacCol::Name => &r.name,
                    VacCol::Start => &r.start,
                    VacCol::End => &r.end,
                }
            }
            Field::Raw => return None,
        })
    }

    pub fn field_mut(&mut self, f: Field) -> Option<&mut String> {
        Some(match f {
            Field::Token => &mut self.token,
            Field::Username => &mut self.username,
            Field::Password => &mut self.password,
            Field::Phone => &mut self.phone,
            Field::Longitude => &mut self.longitude,
            Field::Latitude => &mut self.latitude,
            Field::ActualLocation => &mut self.actual_location,
            Field::JitterM => &mut self.jitter_m,
            Field::WindowStart => &mut self.window_start,
            Field::WindowEnd => &mut self.window_end,
            Field::NewTime => &mut self.new_time,
            Field::TimeJitter => &mut self.time_jitter,
            Field::MaxWait => &mut self.max_wait,
            Field::Tolerance => &mut self.tolerance,
            Field::NotifyKey => &mut self.notify_key,
            Field::FmaaAddress => &mut self.fmaa_address,
            Field::FmaaInstance => &mut self.fmaa_instance,
            Field::FmaaAdb => &mut self.fmaa_adb,
            Field::FmaaMumu => &mut self.fmaa_mumu,
            Field::Opacity => &mut self.opacity,
            Field::SmsPhone => &mut self.sms_phone,
            Field::SmsCode => &mut self.sms_code,
            Field::Loc(i, c) => {
                let r = self.locs.get_mut(i)?;
                match c {
                    LocCol::Long => &mut r.long,
                    LocCol::Lat => &mut r.lat,
                    LocCol::Weight => &mut r.weight,
                    LocCol::Place => &mut r.place,
                }
            }
            Field::Vac(i, c) => {
                let r = self.vacs.get_mut(i)?;
                match c {
                    VacCol::Name => &mut r.name,
                    VacCol::Start => &mut r.start,
                    VacCol::End => &mut r.end,
                }
            }
            Field::Raw => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TimeField {
    WindowStart,
    WindowEnd,
    Schedule,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DateCol {
    Start,
    End,
}

#[derive(Clone, Debug)]
pub enum Picker {
    Time {
        field: TimeField,
        hour: u8,
        minute: u8,
    },
    Date {
        row: usize,
        col: DateCol,
        year: i32,
        month: u32,
    },
    Holiday {
        title: String,
        source_url: String,
        holidays: Vec<(String, String, String)>,
        selected: Vec<bool>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DropdownKind {
    NotifyType,
    FmaaAddress,
    StartupPage,
    QuitAfter,
}

#[derive(Clone, Debug)]
pub struct DropdownMenu {
    pub kind: DropdownKind,
    pub items: Vec<String>,
    pub keys: Vec<String>,
    pub current: Option<usize>,
    pub anchor: Rect,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Nav(Page),
    Theme,
    CheckinNow,
    SaveConfig,
    ReloadConfig,
    RestoreBackup,
    FetchToken,
    OpenUrl(&'static str),
    FetchCalendar,
    ToggleVacationEnabled,
    ToggleVacationNotify,
    ToggleNotifyEnabled,
    PickNotifyType,
    SelectTime(usize),
    PickTime(TimeField),
    PickTimeHour(u8),
    PickTimeMinute(u8),
    PickDate(usize, DateCol),
    DateShift(i32),
    DateChoose(i32),
    HolidayToggle(usize),
    HolidayAdd,
    HolidayCancel,
    HolidayOpenSource,
    RemoveScheduleTime,
    AddLocationRow,
    RemoveLocationRow(usize),
    AddVacationRow,
    RemoveVacationRow(usize),
    ToggleReveal,
    ZoomRaw(i32),
    Focus(Field),
    FocusLogs,
    LogHGrip,
    CopyLogs,
    RawGrip,
    FmaaMode(&'static str),
    FmaaLogin(&'static str),
    ToggleAutoDetect,
    ToggleLaunchOnFailure,
    ToggleRestartServer,
    ToggleRestartProcess,
    ToggleFmaaMinimize,
    ToggleFmaaShutdown,
    PickFmaaAddress,
    FmaaBrowseAdb,
    FmaaBrowseMumu,
    FmaaTest,
    FmaaPreview,
    FmaaSave,
    StartNow,
    StartPlanned,
    StopRun,
    ClearLog,
    OpenProject,
    CopyRepo,
    InstallTasks,
    RemoveTasks,
    ToggleSetting(&'static str),
    ToggleAutostart,
    PickStartupPage,
    PickQuitAfter,
    SetTheme(bool),
    CheckUpdates,
    ApplyUpdates,
    SmsSend,
    SmsVerify,
    SmsCancel,
    ToggleSmsTrust,
    DropdownPick(usize),
}

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub rect: Rect,
    pub action: Action,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Ok,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditMode {
    Form,
    Raw,
}

pub struct LogLine {
    pub time: String,
    pub text: String,
}

pub struct SmsState {
    pub tip: String,
    pub masked: String,
    pub status: String,
    pub error: bool,
    pub sent_at: Option<Instant>,
    pub interval: i64,
    pub sent: bool,
    pub sending: bool,
    pub verifying: bool,
    pub trust: bool,
}

pub enum Msg {
    Log(String),
    EngineExit(i32),
    TokenDone(String),
    TokenError(String),
    SmsRequired {
        tip: String,
        phone: String,
        masked: String,
    },
    SmsSent {
        interval: i64,
        expire: i64,
        masked: String,
    },
    SmsSendError(String),
    SmsRejected(String),
    SmsCancelled,
    CalendarDone {
        title: String,
        source_url: String,
        items: Vec<(String, String, String)>,
    },
    CalendarError(String),
    FmaaDetectDone(fmaa::DetectInfo),
    FmaaProbeDone(Result<fmaa::ProbeResult, String>),
    UpdateCheckDone(Result<UpdateInfo, String>),
    UpdateApplyDone(Result<UpdateResult, String>),
    EngineBootstrapDone(Result<(), String>),
}

pub enum SmsCmd {
    Send(String),
    Verify { phone: String, code: String, trust: bool },
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    Hide,
    Destroy,
    Ignore,
}

pub struct GuiApp {
    pub(super) root: PathBuf,
    pub(super) config_path: PathBuf,
    pub(super) hwnd: HWND,
    pub(super) scale: f64,
    pub(super) dark: bool,
    pub(super) force_visible: bool,
    pub(super) page: Page,
    pub(super) settings: Settings,
    pub(super) exiting: bool,
    pub(super) tray_available: bool,
    pub(super) started: bool,
    pub(super) first_run: bool,
    startup_config_error: Option<String>,

    pub(super) status: String,
    pub(super) toast: Option<(String, Level, Instant)>,

    pub(super) cfg: Value,
    pub(super) original_text: String,
    pub(super) config_state: String,
    pub(super) reveal: bool,
    pub(super) raw_text: String,
    pub(super) raw_font_size: i32,
    pub(super) raw_lines: i32,
    pub(super) raw_scroll: i32,
    pub(super) dirty_form: bool,
    pub(super) dirty_raw: bool,
    pub(super) edit_mode: EditMode,
    pub(super) form: Form,
    pub(super) locs_enabled: bool,
    pub(super) vacation_enabled: bool,
    pub(super) vacation_notify: bool,
    pub(super) notify_enabled: bool,
    pub(super) notify_type: String,
    pub(super) selected_time: Option<usize>,
    pub(super) calendar_busy: bool,
    pub(super) token_busy: bool,
    pub(super) token_button_text: String,
    token_identity: Option<(String, String)>,
    pub(super) focus: Option<Field>,
    pub(super) caret: usize,
    /// 选区锚点（字符下标）；与 caret 不同时构成选区。
    pub(super) sel_anchor: Option<usize>,
    pub(super) mouse_selecting: bool,
    /// 当前聚焦单行输入框的水平滚动偏移（逻辑像素），保证光标始终可见。
    pub(super) field_scroll: i32,
    pub(super) field_metrics: Vec<(Field, Rect, Vec<i32>)>,
    pub(super) raw_metrics: Option<RawMetrics>,
    dbl_click: bool,
    shift_down: bool,
    last_click: Option<(Instant, i32, i32, Field)>,
    pub(super) picker: Option<Picker>,

    pub(super) fmaa_mode: String,
    pub(super) fmaa_login: String,
    pub(super) fmaa_auto_detect: bool,
    pub(super) fmaa_launch_on_failure: bool,
    pub(super) fmaa_restart_server: bool,
    pub(super) fmaa_restart_process: bool,
    pub(super) fmaa_minimize: bool,
    pub(super) fmaa_shutdown: bool,
    pub(super) fmaa_addresses: Vec<String>,
    pub(super) fmaa_testing: bool,
    pub(super) fmaa_status: String,
    pub(super) fmaa_timing: String,
    pub(super) fmaa_detect_pending: bool,

    pub(super) logs: Vec<LogLine>,
    pub(super) log_scroll_back: i32,
    pub(super) log_scroll_x: i32,
    pub(super) log_metrics: Option<LogMetrics>,
    pub(super) log_hbar: Rect,
    log_hdrag: Option<(i32, i32)>,
    pub(super) log_sel_anchor: Option<LogPos>,
    pub(super) log_sel_focus: Option<LogPos>,
    log_selecting: bool,
    pub(super) log_max_w: i32,
    pub(super) log_max_x: i32,
    pub(super) log_width_count: usize,
    pub(super) run_state: String,
    pub(super) run_running: bool,
    pub(super) run_preview: bool,
    run_stopping: bool,
    run_outcome_ok: bool,
    run_outcome_status: Option<&'static str>,
    active_run_auto: bool,
    active_run_force: bool,
    run_needs_sms: bool,
    fmaa_direct_once: bool,
    engine: Option<Arc<Mutex<Child>>>,

    pub(super) clock_text: String,
    pub(super) date_text: String,
    last_second: i64,
    scheduler_at: Instant,
    startup_check_at: Option<Instant>,
    bootstrap_offer_at: Option<Instant>,
    bootstrap_busy: bool,
    sms_req_at: Option<Instant>,
    auto_exit_at: Option<Instant>,
    slots_cache: Option<Vec<Slot>>,
    slots_day: String,
    pub(super) project_version: String,

    pub(super) set_silent_start: bool,
    pub(super) set_minimize_to_tray: bool,
    pub(super) set_confirm_exit: bool,
    pub(super) set_tray_notifications: bool,
    pub(super) set_autostart: bool,
    pub(super) set_autostart_time_limit: bool,
    pub(super) set_check_updates_on_start: bool,
    pub(super) set_shutdown_after_checkin: bool,
    pub(super) startup_page: String,
    pub(super) quit_after: String,
    pub(super) opacity: f64,

    pub(super) update_state: String,
    pub(super) update_detail: String,
    pub(super) update_busy: bool,
    pub(super) last_update: Option<UpdateInfo>,
    pub(super) apply_enabled: bool,
    pub(super) update_progress: f32,

    pub(super) sms: Option<SmsState>,
    pub(super) sms_deadline: Option<Instant>,
    sms_timeout_hit: bool,
    sms_auto_checkin: bool,
    pending_run_force: Option<bool>,
    sms_cmd_tx: Option<Sender<SmsCmd>>,

    pub(super) hits: Vec<Hit>,
    pub(super) hover: Option<(i32, i32)>,
    pub(super) scroll: [i32; 5],
    pub(super) scroll_max: [i32; 5],
    pub(super) raw_view: Rect,
    pub(super) log_view: Rect,
    pub(super) grip_drag: Option<(i32, i32)>,
    pub(super) mouse: (i32, i32),
    pub(super) dropdown: Option<DropdownMenu>,
    pub(super) dropdown_rect: Option<Rect>,
    pub(super) combo_anchors: Vec<(Action, Rect)>,

    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl GuiApp {
    pub fn new(root: PathBuf, force_visible: bool) -> Self {
        let config_path = config_store::default_config_path(Some(&root));
        let first_run = !preferences::settings_path(&root).exists();
        let (tx, rx) = mpsc::channel();
        GuiApp {
            root,
            config_path,
            hwnd: std::ptr::null_mut(),
            scale: 1.0,
            dark: false,
            force_visible,
            page: Page::Overview,
            settings: Settings::default(),
            exiting: false,
            tray_available: false,
            started: false,
            first_run,
            startup_config_error: None,
            status: "就绪".into(),
            toast: None,
            cfg: Value::Mapping(Mapping::new()),
            original_text: String::new(),
            config_state: "已从磁盘读取".into(),
            reveal: false,
            raw_text: String::new(),
            raw_font_size: 10,
            raw_lines: 9,
            raw_scroll: 0,
            dirty_form: false,
            dirty_raw: false,
            edit_mode: EditMode::Form,
            form: Form::default(),
            locs_enabled: true,
            vacation_enabled: true,
            vacation_notify: false,
            notify_enabled: true,
            notify_type: "none".into(),
            selected_time: None,
            calendar_busy: false,
            token_busy: false,
            token_button_text: "自动获取 Token".into(),
            token_identity: None,
            focus: None,
            caret: 0,
            sel_anchor: None,
            mouse_selecting: false,
            field_scroll: 0,
            field_metrics: Vec::new(),
            raw_metrics: None,
            dbl_click: false,
            shift_down: false,
            last_click: None,
            picker: None,
            fmaa_mode: "disabled".into(),
            fmaa_login: "quick".into(),
            fmaa_auto_detect: true,
            fmaa_launch_on_failure: true,
            fmaa_restart_server: true,
            fmaa_restart_process: false,
            fmaa_minimize: false,
            fmaa_shutdown: false,
            fmaa_addresses: Vec::new(),
            fmaa_testing: false,
            fmaa_status: "尚未测试".into(),
            fmaa_timing: FMAA_TIMING_IDLE.into(),
            fmaa_detect_pending: false,
            logs: Vec::new(),
            log_scroll_back: 0,
            log_scroll_x: 0,
            log_metrics: None,
            log_hbar: Rect::new(0, 0, 0, 0),
            log_hdrag: None,
            log_sel_anchor: None,
            log_sel_focus: None,
            log_selecting: false,
            log_max_w: 0,
            log_max_x: 0,
            log_width_count: 0,
            run_state: "任务空闲".into(),
            run_running: false,
            run_preview: false,
            run_stopping: false,
            run_outcome_ok: false,
            run_outcome_status: None,
            active_run_auto: false,
            active_run_force: false,
            run_needs_sms: false,
            fmaa_direct_once: false,
            engine: None,
            clock_text: "--:--:--".into(),
            date_text: String::new(),
            last_second: -1,
            scheduler_at: Instant::now() + Duration::from_secs(8),
            startup_check_at: None,
            bootstrap_offer_at: None,
            bootstrap_busy: false,
            sms_req_at: None,
            auto_exit_at: None,
            slots_cache: None,
            slots_day: String::new(),
            project_version: updater::PROJECT_VERSION.to_string(),
            set_silent_start: true,
            set_minimize_to_tray: true,
            set_confirm_exit: true,
            set_tray_notifications: true,
            set_autostart: false,
            set_autostart_time_limit: true,
            set_check_updates_on_start: false,
            set_shutdown_after_checkin: false,
            startup_page: "overview".into(),
            quit_after: "auto".into(),
            opacity: 1.0,
            update_state: "尚未检查更新".into(),
            update_detail: "可从 GitHub 检查签到引擎更新。".into(),
            update_busy: false,
            last_update: None,
            apply_enabled: false,
            update_progress: 0.0,
            sms: None,
            sms_deadline: None,
            sms_timeout_hit: false,
            sms_auto_checkin: false,
            pending_run_force: None,
            sms_cmd_tx: None,
            hits: Vec::new(),
            hover: None,
            scroll: [0; 5],
            scroll_max: [0; 5],
            raw_view: Rect::new(0, 0, 0, 0),
            log_view: Rect::new(0, 0, 0, 0),
            grip_drag: None,
            mouse: (0, 0),
            dropdown: None,
            dropdown_rect: None,
            combo_anchors: Vec::new(),
            tx,
            rx,
        }
    }

    pub fn attach(&mut self, hwnd: HWND) {
        self.hwnd = hwnd;
        self.scale = unsafe {
            let dpi = GetDpiForWindow(hwnd);
            if dpi > 0 {
                dpi as f64 / 96.0
            } else {
                1.0
            }
        };
        self.settings = preferences::load_settings(&self.root);
        self.dark = self.settings.theme.eq_ignore_ascii_case("dark");
        self.page = Page::from_settings(&self.settings.startup_page);
        self.sync_settings_fields();
    }

    fn sync_settings_fields(&mut self) {
        let s = &self.settings;
        self.set_silent_start = s.silent_start;
        self.set_minimize_to_tray = s.minimize_to_tray;
        self.set_confirm_exit = s.confirm_exit;
        self.set_tray_notifications = s.tray_notifications;
        self.set_autostart = s.autostart;
        self.set_autostart_time_limit = s.autostart_time_limit;
        self.set_check_updates_on_start = s.check_updates_on_start;
        self.set_shutdown_after_checkin = s.shutdown_after_checkin;
        self.startup_page = if s.startup_page.is_empty() {
            "overview".into()
        } else {
            s.startup_page.clone()
        };
        self.quit_after = if s.quit_after_checkin.is_empty() {
            "auto".into()
        } else {
            s.quit_after_checkin.clone()
        };
        self.opacity = if s.window_opacity <= 0.0 {
            1.0
        } else {
            s.window_opacity.clamp(0.75, 1.0)
        };
        self.form.opacity = format!("{:.2}", self.opacity);
    }

    pub fn start_hidden(&self) -> bool {
        // 首次运行（尚未生成本机偏好）始终正常显示窗口，避免新用户以为程序没启动。
        !self.force_visible && !self.first_run && self.settings.silent_start
    }

    pub fn set_tray_available(&mut self, available: bool) {
        self.tray_available = available;
    }

    pub fn tray_available(&self) -> bool {
        self.tray_available && !self.exiting
    }

    pub fn request_exit(&mut self) {
        self.exiting = true;
    }

    pub fn on_window_hidden(&mut self) {
        self.focus = None;
        self.grip_drag = None;
        self.hover = None;
        self.mouse_selecting = false;
        self.log_selecting = false;
        self.log_hdrag = None;
        self.dropdown = None;
        self.dropdown_rect = None;
        self.picker = None;
        // 隐藏/最小化期间用不到的缓存立即释放，托盘常驻时内存占用更低。
        self.hits.clear();
        self.hits.shrink_to_fit();
        self.combo_anchors.clear();
        self.combo_anchors.shrink_to_fit();
        self.field_metrics.clear();
        self.field_metrics.shrink_to_fit();
        self.raw_metrics = None;
        self.log_metrics = None;
        self.slots_cache = None;
        unsafe {
            super::sync_timer_rate(self.hwnd);
            super::trim_working_set();
        }
    }

    pub fn show_from_tray(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        unsafe {
            ShowWindow(self.hwnd, SW_SHOW);
            ShowWindow(self.hwnd, SW_RESTORE);
            SetForegroundWindow(self.hwnd);
        }
        self.apply_window_preferences();
        unsafe {
            super::sync_timer_rate(self.hwnd);
        }
        self.update_clock(true);
        self.invalidate();
    }

    pub fn apply_window_preferences(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        let opacity = self.settings.window_opacity.clamp(0.75, 1.0);
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            let layered = ex & WS_EX_LAYERED != 0;
            if opacity < 0.999 {
                if !layered {
                    SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, (ex | WS_EX_LAYERED) as isize);
                }
                let alpha = (opacity * 255.0).round().clamp(0.0, 255.0) as u8;
                SetLayeredWindowAttributes(self.hwnd, 0, alpha, LWA_ALPHA);
            } else if layered {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as isize);
                SetLayeredWindowAttributes(self.hwnd, 0, 255, LWA_ALPHA);
            }
            if self.settings.always_on_top {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub fn on_startup(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.load_config_into_ui(true);
        self.sync_settings_fields();
        if self.first_run {
            self.page = Page::Config;
            self.status = "首次运行：请填写账号密码并保存配置".into();
        }
        if let Some(err) = self.startup_config_error.take() {
            self.status = "配置读取失败，请打开窗口查看".into();
            self.append_log(&format!("[配置] 读取失败：{err}\n"));
        }
        if !engine_bootstrap_env_disabled() {
            if let Some(problem) = crate::desktop::engine::environment_problem(&self.root) {
                self.status = "缺少 Python 运行环境或依赖".into();
                self.append_log(&format!("[环境] {problem}\n"));
                self.error_box("缺少 Python 运行环境或依赖", &problem);
            }
        }
        self.project_version = updater::read_project_version(&self.root);
        self.update_clock(true);
        self.refresh_last_checkin_from_disk();
        self.scheduler_at = Instant::now() + Duration::from_secs(8);
        if self.set_check_updates_on_start {
            self.startup_check_at = Some(Instant::now() + Duration::from_millis(1200));
        }
        self.sms_req_at = Some(Instant::now() + Duration::from_millis(900));
        if !self.engine_ready() && !engine_bootstrap_env_disabled() {
            self.bootstrap_offer_at = Some(Instant::now() + Duration::from_millis(600));
        }
        if self.page == Page::Fmaa {
            self.start_fmaa_detect();
        }
        self.invalidate();
    }

    fn engine_ready(&self) -> bool {
        self.root
            .join(crate::desktop::local_source::ENGINE_DIR_NAME)
            .join("main.py")
            .is_file()
    }

    /// 首次运行（或上游目录被删）时询问是否下载上游签到项目。
    fn offer_engine_bootstrap(&mut self) {
        if self.engine_ready() || self.bootstrap_busy || engine_bootstrap_env_disabled() {
            return;
        }
        let text = "当前目录缺少上游签到项目（fzu-auto-checkin-main/），首次使用需要通过镜像站下载（约 2 MB）。\n\n\
下载后会自动放到 fzu-auto-checkin-main/，签到时直接执行上游项目的 Python 代码；\n\
之后可随时检查上游更新；你的 config.yaml、账号信息和偏好不会被上传。\n\n\
现在下载吗？";
        if self.ask_yes_no("下载上游项目", text) {
            self.start_engine_bootstrap();
        } else {
            self.set_status("未下载上游项目：重启程序可再次下载");
            self.invalidate();
        }
    }

    fn start_engine_bootstrap(&mut self) {
        if self.bootstrap_busy || self.engine_ready() {
            return;
        }
        self.bootstrap_busy = true;
        self.set_status("正在下载上游签到项目…");
        self.append_log("\n=== 首次下载上游签到项目 ===\n");
        self.invalidate();
        let root = self.root.clone();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = updater::bootstrap_engine(&root, 60.0)
                .map(|_| ())
                .map_err(|e| e.0);
            let _ = tx.send(Msg::EngineBootstrapDone(result));
        });
    }

    pub fn invalidate(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                // 窗口隐藏或最小化时不排队重绘，等恢复显示时统一刷新。
                if IsWindowVisible(self.hwnd) == 0 || IsIconic(self.hwnd) != 0 {
                    return;
                }
                InvalidateRect(self.hwnd, std::ptr::null(), 0);
            }
        }
    }

    pub fn palette(&self) -> Palette {
        if self.dark {
            DARK
        } else {
            LIGHT
        }
    }

    // ------------------------------------------------------------------ 提示
    pub fn set_status(&mut self, text: &str) {
        self.status = text.to_string();
    }

    pub fn show_toast(&mut self, text: &str, level: Level) {
        self.toast = Some((text.to_string(), level, Instant::now()));
        self.invalidate();
    }

    fn ask_yes_no(&self, title: &str, text: &str) -> bool {
        if self.hwnd.is_null() {
            return false;
        }
        let t = wide(title);
        let x = wide(text);
        let r = unsafe { MessageBoxW(self.hwnd, x.as_ptr(), t.as_ptr(), MB_YESNO | MB_ICONQUESTION) };
        r == IDYES
    }

    fn info_box(&self, title: &str, text: &str) {
        if self.hwnd.is_null() {
            return;
        }
        let t = wide(title);
        let x = wide(text);
        unsafe {
            MessageBoxW(self.hwnd, x.as_ptr(), t.as_ptr(), MB_OK | MB_ICONINFORMATION);
        }
    }

    fn warn_box(&self, title: &str, text: &str) {
        if self.hwnd.is_null() {
            return;
        }
        let t = wide(title);
        let x = wide(text);
        unsafe {
            MessageBoxW(self.hwnd, x.as_ptr(), t.as_ptr(), MB_OK | MB_ICONWARNING);
        }
    }

    fn error_box(&self, title: &str, text: &str) {
        if self.hwnd.is_null() {
            return;
        }
        let t = wide(title);
        let x = wide(text);
        unsafe {
            MessageBoxW(self.hwnd, x.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR);
        }
    }

    fn clipboard_set(&self, text: &str) {
        unsafe {
            if OpenClipboard(self.hwnd) == 0 {
                return;
            }
            EmptyClipboard();
            let data = wide(text);
            let bytes = data.len() * 2;
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if !handle.is_null() {
                let ptr = GlobalLock(handle) as *mut u16;
                if !ptr.is_null() {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
                    GlobalUnlock(handle);
                }
                SetClipboardData(13, handle);
            }
            CloseClipboard();
        }
    }

    fn clipboard_get(&self) -> Option<String> {
        unsafe {
            if OpenClipboard(self.hwnd) == 0 {
                return None;
            }
            let handle = GetClipboardData(13);
            let mut out = None;
            if !handle.is_null() {
                let ptr = GlobalLock(handle) as *const u16;
                if !ptr.is_null() {
                    let mut len = 0usize;
                    while *ptr.add(len) != 0 && len < 200_000 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(ptr, len);
                    out = Some(String::from_utf16_lossy(slice));
                    GlobalUnlock(handle);
                }
            }
            CloseClipboard();
            out
        }
    }

    fn open_url(&self, url: &str) -> bool {
        let op = wide("open");
        let target = wide(url);
        let r = unsafe {
            ShellExecuteW(
                self.hwnd,
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if r as isize <= 32 {
            self.warn_box("无法打开网址", "系统没有可用的默认浏览器。");
            false
        } else {
            true
        }
    }

    // ------------------------------------------------------------------ 日志
    pub fn append_log(&mut self, text: &str) {
        let stamp = chrono::Local::now().format("%H:%M:%S").to_string();
        for line in text.lines() {
            let (time, content) = if line.trim().is_empty() {
                (String::new(), String::new())
            } else {
                (format!("{stamp}  "), line.to_string())
            };
            self.logs.push(LogLine { time, text: content });
        }
        if self.logs.len() > 800 {
            let removed = 200usize;
            self.logs.drain(0..removed);
            self.log_width_count = 0;
            self.log_metrics = None;
            let shift = |p: LogPos| -> Option<LogPos> {
                p.line
                    .checked_sub(removed)
                    .map(|line| LogPos { line, col: p.col })
            };
            self.log_sel_anchor = self.log_sel_anchor.and_then(shift);
            self.log_sel_focus = self.log_sel_focus.and_then(shift);
        }
        if self.log_scroll_back > 0 {
            self.log_scroll_back += 2;
        }
    }

    pub fn clear_logs(&mut self) {
        self.logs.clear();
        self.log_scroll_back = 0;
        self.log_scroll_x = 0;
        self.log_metrics = None;
        self.log_sel_anchor = None;
        self.log_sel_focus = None;
        self.log_selecting = false;
        self.log_width_count = 0;
        self.log_max_w = 0;
        self.log_max_x = 0;
        self.invalidate();
    }

    // ------------------------------------------------------------------ 日志选择与复制
    pub(super) fn log_selection_order(&self) -> Option<(LogPos, LogPos)> {
        let a = self.log_sel_anchor?;
        let b = self.log_sel_focus?;
        if a == b {
            return None;
        }
        let clamp = |p: LogPos| -> Option<LogPos> {
            let line = self.logs.get(p.line)?;
            let len = log_line_display(line).chars().count();
            Some(LogPos {
                line: p.line,
                col: p.col.min(len),
            })
        };
        let a = clamp(a)?;
        let b = clamp(b)?;
        if (a.line, a.col) <= (b.line, b.col) {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    fn selected_log_text(&self) -> Option<String> {
        let (a, b) = self.log_selection_order()?;
        let mut out = String::new();
        for line_idx in a.line..=b.line {
            let Some(line) = self.logs.get(line_idx) else {
                break;
            };
            let chars: Vec<char> = log_line_display(line).chars().collect();
            let start = if line_idx == a.line { a.col } else { 0 };
            let end = if line_idx == b.line {
                b.col
            } else {
                chars.len()
            };
            if line_idx > a.line {
                out.push('\n');
            }
            if start < chars.len() {
                let end = end.min(chars.len());
                if end > start {
                    out.extend(&chars[start..end]);
                }
            }
        }
        Some(out)
    }

    fn all_log_text(&self) -> String {
        self.logs
            .iter()
            .map(log_line_display)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn copy_logs_selection_or_all(&mut self) {
        let text = self
            .selected_log_text()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.all_log_text());
        if text.is_empty() {
            self.set_status("没有可复制的日志");
        } else {
            self.clipboard_set(&text);
            self.set_status(&format!("已复制 {} 个字符的日志", text.chars().count()));
        }
        self.invalidate();
    }

    fn log_pos_at(&self, x: i32, y: i32) -> Option<LogPos> {
        let m = self.log_metrics.as_ref()?;
        if m.lines.is_empty() || self.logs.is_empty() {
            return None;
        }
        let rel_y = y - m.rect.y;
        let row = (rel_y / m.line_h.max(1)).clamp(0, m.lines.len() as i32 - 1) as usize;
        let metric = &m.lines[row];
        let local = x - m.rect.x + m.scroll_x;
        let col = nearest_offset(&metric.offsets, local);
        Some(LogPos {
            line: metric.idx.min(self.logs.len() - 1),
            col,
        })
    }

    // ------------------------------------------------------------------ 配置载入/填充
    fn clear_dirty_flags(&mut self) {
        self.dirty_form = false;
        self.dirty_raw = false;
        self.edit_mode = EditMode::Form;
    }

    fn mark_form_dirty(&mut self) {
        self.dirty_form = true;
        self.edit_mode = EditMode::Form;
        self.config_state = "有未保存修改".into();
    }

    fn mark_raw_dirty(&mut self) {
        self.dirty_raw = true;
        self.edit_mode = EditMode::Raw;
        self.config_state = "有未保存修改".into();
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty_form || self.dirty_raw
    }

    fn update_locs_enabled(&mut self) {
        self.locs_enabled = self.form.locs.iter().any(LocRow::is_empty) || self.form.locs.is_empty();
    }

    fn load_config_into_ui(&mut self, initial: bool) {
        match config_store::read_config(&self.config_path) {
            Ok((cfg, text)) => {
                self.cfg = cfg.clone();
                self.original_text = text;
                self.reveal = false;
                self.picker = None;
                self.populate_form(&cfg);
                self.populate_raw(true);
                self.clear_dirty_flags();
                self.refresh_summary();
                self.config_state = "已从磁盘读取".into();
                if !initial {
                    self.set_status("配置已重新读取");
                }
            }
            Err(err) => {
                if initial {
                    self.startup_config_error = Some(err.0);
                    self.set_status("配置读取失败，请打开窗口查看");
                } else {
                    self.error_box("配置读取失败", &err.0);
                }
            }
        }
    }

    fn populate_form(&mut self, cfg: &Value) {
        let text_of = |path: &str, default: &str| -> String {
            get_path(cfg, path)
                .map(yaml_to_text)
                .unwrap_or_else(|| default.to_string())
        };
        let masked = |path: &str, default: &str| -> String {
            let v = text_of(path, default);
            if v.is_empty() {
                v
            } else if matches!(path, "user.token" | "user.password" | "notify.serverchan_key") {
                config_store::MASK.to_string()
            } else {
                v
            }
        };
        self.form.token = masked("user.token", "");
        self.form.username = text_of("user.username", "");
        self.form.password = masked("user.password", "");
        self.form.phone = crate::config::decrypt_phone(&text_of("user.phone", ""));
        self.form.longitude = text_of("checkin.longitude", "");
        self.form.latitude = text_of("checkin.latitude", "");
        self.form.actual_location = text_of("checkin.actual_location", "");
        self.form.jitter_m = text_of("checkin.location_jitter_m", "");
        if self.form.jitter_m.trim().is_empty() {
            let legacy = text_of("checkin.jitter_radius_m", "");
            if !legacy.trim().is_empty() {
                self.form.jitter_m = legacy;
            }
        }
        let fallback = |v: String, def: &str| {
            if v.trim().is_empty() {
                def.to_string()
            } else {
                v
            }
        };
        self.form.window_start = fallback(text_of("checkin.schedule.window_start", ""), "21:00");
        self.form.window_end = fallback(text_of("checkin.schedule.window_end", ""), "23:59");
        self.form.time_jitter = fallback(text_of("checkin.schedule.time_jitter_minutes", ""), "0");
        self.form.max_wait = fallback(text_of("checkin.schedule.max_wait_minutes", ""), "12");
        self.form.tolerance = fallback(text_of("checkin.schedule.tolerance_minutes", ""), "5");
        self.form.notify_key = masked("notify.serverchan_key", "");
        self.form.fmaa_mode = text_of("fmaa.mode", "disabled");
        self.form.fmaa_login = text_of("fmaa.login", "quick");
        self.form.fmaa_instance = text_of("fmaa.instance", "1");
        self.form.fmaa_address = text_of("fmaa.address", "");
        self.form.fmaa_adb = text_of("fmaa.adb_path", "");
        self.form.fmaa_mumu = text_of("fmaa.mumu_path", "");

        self.vacation_enabled = cfg
            .get("vacation")
            .and_then(|v| v.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.vacation_notify = cfg
            .get("vacation")
            .and_then(|v| v.get("notify"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.notify_enabled = cfg
            .get("notify")
            .and_then(|v| v.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let raw_type = text_of("notify.type", "none");
        self.notify_type = match raw_type.as_str() {
            "serverchan" | "windows" | "none" => raw_type,
            _ => "none".into(),
        };
        self.fmaa_mode = match self.form.fmaa_mode.as_str() {
            "fallback" | "takeover" | "disabled" => self.form.fmaa_mode.clone(),
            _ => "disabled".into(),
        };
        self.fmaa_login = match self.form.fmaa_login.as_str() {
            "password" | "quick" => self.form.fmaa_login.clone(),
            _ => "quick".into(),
        };
        self.fmaa_auto_detect = cfg
            .get("fmaa")
            .and_then(|v| v.get("auto_detect"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.fmaa_launch_on_failure = cfg
            .get("fmaa")
            .and_then(|v| v.get("launch_on_failure"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.fmaa_restart_server = cfg
            .get("fmaa")
            .and_then(|v| v.get("restart_adb_server"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.fmaa_restart_process = cfg
            .get("fmaa")
            .and_then(|v| v.get("restart_adb_process"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.fmaa_minimize = cfg
            .get("fmaa")
            .and_then(|v| v.get("minimize_emulator"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.fmaa_shutdown = cfg
            .get("fmaa")
            .and_then(|v| v.get("shutdown_after"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        self.form.locs.clear();
        if let Some(items) = get_path(cfg, "checkin.locations").and_then(Value::as_sequence) {
            for item in items {
                if !item.is_mapping() {
                    continue;
                }
                let s = |key: &str| item.get(key).map(yaml_to_text).unwrap_or_default();
                self.form.locs.push(LocRow {
                    long: s("longitude"),
                    lat: s("latitude"),
                    weight: s("weight"),
                    place: s("actual_location"),
                });
            }
        }
        self.update_locs_enabled();

        self.form.vacs.clear();
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        if let Some(items) = get_path(cfg, "vacation.skip_ranges").and_then(Value::as_sequence) {
            for item in items {
                if !item.is_mapping() {
                    continue;
                }
                let name = item.get("name").map(yaml_to_text).unwrap_or_default();
                let start = item
                    .get("start")
                    .map(yaml_to_text)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| today.clone());
                let end = item
                    .get("end")
                    .map(yaml_to_text)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| today.clone());
                self.form.vacs.push(VacRow { name, start, end });
            }
        }
        let mut times: Vec<String> = match get_path(cfg, "checkin.schedule.times") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Sequence(items)) => items
                .iter()
                .map(yaml_to_text_trim)
                .filter(|s| !s.is_empty())
                .collect(),
            _ => vec!["21:35".into()],
        };
        times.sort_by(|a, b| time_sort_key(a).cmp(&time_sort_key(b)));
        times.dedup();
        self.form.times = times;
        if let Some(first) = self.form.times.first() {
            self.form.new_time = first.clone();
        }
        self.selected_time = None;
    }

    fn populate_raw(&mut self, masked: bool) {
        let text = if masked {
            config_store::mask_secrets_text(&self.original_text)
        } else {
            crate::config::decrypt_phone_text(&self.original_text)
        };
        self.raw_text = text;
        self.reveal = !masked;
        self.raw_scroll = 0;
    }

    fn selected_locations(&self) -> Result<Vec<Value>, String> {
        let mut out = Vec::new();
        for (i, row) in self.form.locs.iter().enumerate() {
            if row.is_empty() {
                continue;
            }
            let long = row.long.trim();
            let lat = row.lat.trim();
            let actual = row.place.trim();
            let weight_text = row.weight.trim();
            let index = i + 1;
            if long.is_empty() || lat.is_empty() {
                return Err(format!("位置池第 {index} 项需要填写经度和纬度。"));
            }
            let mut map = Mapping::new();
            map.insert(Value::String("longitude".into()), Value::String(long.into()));
            map.insert(Value::String("latitude".into()), Value::String(lat.into()));
            if !actual.is_empty() {
                map.insert(
                    Value::String("actual_location".into()),
                    Value::String(actual.into()),
                );
            }
            if !weight_text.is_empty() {
                let weight: f64 = weight_text
                    .parse()
                    .map_err(|_| format!("位置池第 {index} 项的权重必须是数字。"))?;
                if weight <= 0.0 {
                    return Err(format!("位置池第 {index} 项的权重必须大于 0。"));
                }
                let num = if weight.fract() == 0.0 {
                    Value::Number((weight as i64).into())
                } else {
                    Value::Number(weight.into())
                };
                map.insert(Value::String("weight".into()), num);
            }
            out.push(Value::Mapping(map));
        }
        Ok(out)
    }

    fn remove_path(value: &mut Value, path: &str) {
        let parts: Vec<&str> = path.split('.').collect();
        let mut current = value;
        for part in &parts[..parts.len() - 1] {
            match current
                .as_mapping_mut()
                .and_then(|m| m.get_mut(Value::String((*part).into())))
            {
                Some(next) => current = next,
                None => return,
            }
        }
        if let Some(map) = current.as_mapping_mut() {
            map.remove(Value::String(parts[parts.len() - 1].into()));
        }
    }

    fn parse_number_field(v: &str, key: &str) -> Result<Value, String> {
        if v.trim().is_empty() {
            return Ok(Value::Null);
        }
        let n: f64 = v
            .trim()
            .parse()
            .map_err(|_| format!("{key} 必须是数字。"))?;
        Ok(if n.fract() == 0.0 {
            Value::Number((n as i64).into())
        } else {
            Value::Number(n.into())
        })
    }

    fn form_to_config(&self) -> Result<Value, String> {
        let mut cfg = self.cfg.clone();
        let set_str = |cfg: &mut Value, path: &str, v: &str| {
            set_path(cfg, path, Value::String(v.trim().to_string()));
        };
        set_str(&mut cfg, "user.token", &self.form.token);
        set_str(&mut cfg, "user.username", &self.form.username);
        set_str(&mut cfg, "user.password", &self.form.password);
        set_str(&mut cfg, "user.phone", &self.form.phone);
        set_str(&mut cfg, "checkin.longitude", &self.form.longitude);
        set_str(&mut cfg, "checkin.latitude", &self.form.latitude);
        set_str(&mut cfg, "checkin.actual_location", &self.form.actual_location);
        set_path(
            &mut cfg,
            "checkin.location_jitter_m",
            Self::parse_number_field(&self.form.jitter_m, "checkin.location_jitter_m")?,
        );
        set_str(&mut cfg, "checkin.schedule.window_start", &self.form.window_start);
        set_str(&mut cfg, "checkin.schedule.window_end", &self.form.window_end);
        set_path(
            &mut cfg,
            "checkin.schedule.time_jitter_minutes",
            Self::parse_number_field(
                &self.form.time_jitter,
                "checkin.schedule.time_jitter_minutes",
            )?,
        );
        set_path(
            &mut cfg,
            "checkin.schedule.max_wait_minutes",
            Self::parse_number_field(&self.form.max_wait, "checkin.schedule.max_wait_minutes")?,
        );
        set_path(
            &mut cfg,
            "checkin.schedule.tolerance_minutes",
            Self::parse_number_field(&self.form.tolerance, "checkin.schedule.tolerance_minutes")?,
        );
        let times: Vec<Value> = self.form.times.iter().cloned().map(Value::String).collect();
        set_path(&mut cfg, "checkin.schedule.times", Value::Sequence(times));
        let locations = self.selected_locations()?;
        if !locations.is_empty() {
            set_path(&mut cfg, "checkin.locations", Value::Sequence(locations));
        } else {
            Self::remove_path(&mut cfg, "checkin.locations");
        }
        set_path(&mut cfg, "vacation.enabled", Value::Bool(self.vacation_enabled));
        set_path(&mut cfg, "vacation.notify", Value::Bool(self.vacation_notify));
        let ranges: Vec<Value> = self
            .form
            .vacs
            .iter()
            .map(|row| {
                let mut m = Mapping::new();
                m.insert(
                    Value::String("name".into()),
                    Value::String(row.name.trim().into()),
                );
                m.insert(
                    Value::String("start".into()),
                    Value::String(row.start.trim().into()),
                );
                m.insert(
                    Value::String("end".into()),
                    Value::String(row.end.trim().into()),
                );
                Value::Mapping(m)
            })
            .collect();
        set_path(&mut cfg, "vacation.skip_ranges", Value::Sequence(ranges));
        set_path(&mut cfg, "notify.enabled", Value::Bool(self.notify_enabled));
        set_path(&mut cfg, "notify.type", Value::String(self.notify_type.clone()));
        set_str(&mut cfg, "notify.serverchan_key", &self.form.notify_key);
        set_str(&mut cfg, "fmaa.mode", &self.fmaa_mode);
        set_str(&mut cfg, "fmaa.login", &self.fmaa_login);
        set_str(&mut cfg, "fmaa.instance", &self.form.fmaa_instance);
        set_str(&mut cfg, "fmaa.address", &self.form.fmaa_address);
        set_str(&mut cfg, "fmaa.adb_path", &self.form.fmaa_adb);
        set_str(&mut cfg, "fmaa.mumu_path", &self.form.fmaa_mumu);
        set_path(&mut cfg, "fmaa.auto_detect", Value::Bool(self.fmaa_auto_detect));
        set_path(
            &mut cfg,
            "fmaa.launch_on_failure",
            Value::Bool(self.fmaa_launch_on_failure),
        );
        set_path(
            &mut cfg,
            "fmaa.restart_adb_server",
            Value::Bool(self.fmaa_restart_server),
        );
        set_path(
            &mut cfg,
            "fmaa.restart_adb_process",
            Value::Bool(self.fmaa_restart_process),
        );
        set_path(
            &mut cfg,
            "fmaa.minimize_emulator",
            Value::Bool(self.fmaa_minimize),
        );
        set_path(
            &mut cfg,
            "fmaa.shutdown_after",
            Value::Bool(self.fmaa_shutdown),
        );
        let mut out = config_store::restore_masked_values(&self.cfg, &cfg);
        crate::config::encrypt_phone_value(&mut out);
        Ok(out)
    }

    fn raw_to_config(&self) -> Result<Value, String> {
        let edited: Value = serde_yaml::from_str(&self.raw_text)
            .map_err(|e| format!("YAML 格式有误：\n{e}"))?;
        if !edited.is_mapping() {
            return Err("YAML 顶层必须是键值映射。".into());
        }
        let mut out = config_store::restore_masked_values(&self.cfg, &edited);
        crate::config::encrypt_phone_value(&mut out);
        Ok(out)
    }

    fn save_active_config(&mut self) -> bool {
        let mut mode = self.edit_mode;
        if self.dirty_form && self.dirty_raw {
            let use_raw = self.ask_yes_no(
                "选择保存内容",
                "普通表单和 YAML 高级编辑都有修改。\n是：保存 YAML；否：保存普通表单。",
            );
            mode = if use_raw { EditMode::Raw } else { EditMode::Form };
        }
        let cfg = match mode {
            EditMode::Form => self.form_to_config(),
            EditMode::Raw => self.raw_to_config(),
        };
        let cfg = match cfg {
            Ok(c) => c,
            Err(e) => {
                self.error_box("无法保存", &e);
                return false;
            }
        };
        let (errors, warnings) = config_store::validate_config(&cfg);
        if !errors.is_empty() {
            self.error_box("无法保存", &errors.join("\n"));
            return false;
        }
        let backup = match config_store::save_config(&self.config_path, &cfg, Some(&self.original_text)) {
            Ok(b) => b,
            Err(e) => {
                self.error_box("无法保存", &e.0);
                return false;
            }
        };
        let mut display_cfg = cfg.clone();
        crate::config::decrypt_phone_value(&mut display_cfg);
        self.cfg = display_cfg.clone();
        self.original_text = config_store::dump_config(&cfg);
        self.reveal = false;
        self.edit_mode = EditMode::Form;
        self.populate_form(&display_cfg);
        self.populate_raw(true);
        self.clear_dirty_flags();
        self.refresh_summary();
        self.sync_scheduled_tasks_after_save();
        self.config_state = "已保存".into();
        self.set_status("配置已保存并生成备份");
        let name = backup
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let unchanged = name == "unchanged";
        let mut message = "配置已保存。".to_string();
        if !unchanged {
            message.push_str(&format!("\n备份：{name}"));
        }
        if !warnings.is_empty() {
            message.push_str(&format!("\n\n提示：\n{}", warnings.join("\n\n")));
            self.info_box("保存成功", &message);
        } else {
            self.show_toast(
                if unchanged {
                    "配置已保存"
                } else {
                    "配置已保存并生成备份"
                },
                Level::Ok,
            );
        }
        true
    }

    fn sync_scheduled_tasks_after_save(&mut self) {
        if self.settings.scheduled_tasks.is_empty() {
            return;
        }
        let times: Vec<String> = match get_path(&self.cfg, "checkin.schedule.times") {
            Some(Value::Sequence(items)) => items
                .iter()
                .filter_map(|v| {
                    let t = yaml_to_text_trim(v);
                    task_scheduler::as_time(&t).ok().map(task_scheduler::clock)
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut times = times;
        if times.is_empty() {
            times = vec!["21:35".to_string()];
        }
        times.sort();
        times.dedup();
        if self.settings.scheduled_tasks == times {
            return;
        }
        if let Err(e) = task_scheduler::install_times(&self.root, &times) {
            self.append_log(&format!("[计划任务] 更新失败：{e}\n"));
            return;
        }
        self.settings.scheduled_tasks = times;
        let _ = preferences::save_settings(&self.root, &self.settings);
    }

    fn reload_from_disk(&mut self) {
        if self.is_dirty()
            && !self.ask_yes_no("放弃修改", "当前有未保存修改，确定重新读取磁盘配置吗？")
        {
            return;
        }
        self.load_config_into_ui(false);
    }

    fn restore_previous_config(&mut self) {
        let backup = config_store::config_backup_path(&self.config_path);
        if !backup.is_file() {
            self.info_box("没有备份", "暂无可恢复的配置备份。");
            return;
        }
        if !self.ask_yes_no("恢复备份", "用上次保存前的备份替换当前配置吗？") {
            return;
        }
        if let Err(e) = config_store::restore_config_backup(&self.config_path, Some(&backup)) {
            self.error_box("恢复失败", &e.0);
            return;
        }
        self.load_config_into_ui(false);
        self.set_status("已恢复配置备份");
        self.show_toast("已恢复配置备份", Level::Ok);
    }

    fn open_config_url(&self, key: &str) {
        let field = key.rsplit('.').next().unwrap_or(key);
        let url = self
            .cfg
            .get("user")
            .and_then(|u| u.get(field))
            .map(yaml_to_text)
            .unwrap_or_default();
        let url = url.trim();
        if url.is_empty() {
            self.warn_box("网址为空", "高级编辑中尚未配置该学校网址。");
            return;
        }
        self.open_url(url);
    }

    fn open_amap_picker(&self) {
        let op = wide("open");
        let target = wide(AMAP_PICKER_URL);
        let r = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                self.hwnd,
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if r as isize <= 32 {
            self.warn_box("无法打开高德选点", "系统没有可用的默认浏览器。");
        }
    }

    fn current_form_password(&self) -> String {
        let v = self.form.password.trim();
        if v == config_store::MASK {
            get_path(&self.cfg, "user.password")
                .map(yaml_to_text)
                .unwrap_or_default()
        } else {
            v.to_string()
        }
    }

    fn login_refresh_reason(&self) -> &'static str {
        let token = get_path(&self.cfg, "user.token")
            .map(yaml_to_text_trim)
            .unwrap_or_default();
        let username = get_path(&self.cfg, "user.username")
            .map(yaml_to_text_trim)
            .unwrap_or_default();
        let password = get_path(&self.cfg, "user.password")
            .map(yaml_to_text)
            .unwrap_or_default();
        if !token.is_empty() {
            return "";
        }
        if !username.is_empty() && !password.is_empty() {
            "missing-token"
        } else {
            "no-credentials"
        }
    }

    fn toggle_reveal(&mut self) {
        if self.edit_mode == EditMode::Raw
            && self.dirty_raw
            && !self.ask_yes_no("放弃修改", "切换显示方式会重新载入 YAML，放弃未保存修改吗？")
        {
            return;
        }
        if self.edit_mode == EditMode::Raw && self.dirty_raw {
            self.dirty_raw = false;
            if !self.dirty_form {
                self.config_state = "已从磁盘读取".into();
            }
        }
        let reveal_next = !self.reveal;
        self.populate_raw(!reveal_next);
        self.invalidate();
    }

    fn zoom_raw(&mut self, delta: i32) {
        if delta == 0 {
            self.raw_font_size = 10;
        } else {
            self.raw_font_size = (self.raw_font_size + delta).clamp(7, 18);
        }
        self.invalidate();
    }

    fn add_schedule_time(&mut self) {
        let value = self.form.new_time.trim().to_string();
        if value.is_empty() {
            return;
        }
        if !self.form.times.iter().any(|t| t == &value) {
            self.form.times.push(value);
            self.form
                .times
                .sort_by(|a, b| time_sort_key(a).cmp(&time_sort_key(b)));
            self.form.times.dedup();
            if let Some(first) = self.form.times.first() {
                self.form.new_time = first.clone();
            }
            self.mark_form_dirty();
        }
    }

    fn open_time_picker(&mut self, field: TimeField) {
        if matches!(self.picker, Some(Picker::Time { field: f, .. }) if f == field) {
            self.picker = None;
            return;
        }
        let source = match field {
            TimeField::WindowStart => &self.form.window_start,
            TimeField::WindowEnd => &self.form.window_end,
            TimeField::Schedule => &self.form.new_time,
        };
        let (hour, minute) = parse_hhmm(source).unwrap_or((21, 35));
        self.picker = Some(Picker::Time { field, hour, minute });
    }

    fn confirm_time(&mut self, hour: u8, minute: u8) {
        let value = format!("{hour:02}:{minute:02}");
        let Some(Picker::Time { field, .. }) = self.picker.take() else {
            return;
        };
        match field {
            TimeField::WindowStart => {
                self.form.window_start = value;
                self.mark_form_dirty();
            }
            TimeField::WindowEnd => {
                self.form.window_end = value;
                self.mark_form_dirty();
            }
            TimeField::Schedule => {
                self.form.new_time = value;
                self.mark_form_dirty();
                self.add_schedule_time();
            }
        }
    }

    fn open_date_picker(&mut self, row: usize, col: DateCol) {
        if matches!(self.picker, Some(Picker::Date { row: r, col: c, .. }) if r == row && c == col) {
            self.picker = None;
            return;
        }
        let Some(vrow) = self.form.vacs.get(row) else {
            return;
        };
        let raw = match col {
            DateCol::Start => &vrow.start,
            DateCol::End => &vrow.end,
        };
        let today = chrono::Local::now().date_naive();
        let date = chrono::NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d").unwrap_or(today);
        use chrono::Datelike;
        self.picker = Some(Picker::Date {
            row,
            col,
            year: date.year(),
            month: date.month(),
        });
    }

    fn shift_date_month(&mut self, offset: i32) {
        if let Some(Picker::Date { year, month, .. }) = &mut self.picker {
            let m = *month as i32 - 1 + offset;
            *year += m.div_euclid(12);
            *month = (m.rem_euclid(12) + 1) as u32;
        }
    }

    fn choose_date(&mut self, day: i32) {
        let Some(Picker::Date {
            row,
            col,
            year,
            month,
        }) = self.picker.clone()
        else {
            return;
        };
        let Some(date) = chrono::NaiveDate::from_ymd_opt(year, month, day.max(1) as u32) else {
            return;
        };
        let Some(vrow) = self.form.vacs.get_mut(row) else {
            return;
        };
        let text = date.format("%Y-%m-%d").to_string();
        match col {
            DateCol::Start => vrow.start = text,
            DateCol::End => vrow.end = text,
        }
        self.picker = None;
        self.mark_form_dirty();
    }

    fn toggle_holiday(&mut self, index: usize) {
        if let Some(Picker::Holiday { selected, .. }) = &mut self.picker {
            if let Some(v) = selected.get_mut(index) {
                *v = !*v;
            }
        }
    }

    fn add_selected_holidays(&mut self) {
        let Some(Picker::Holiday {
            holidays, selected, ..
        }) = self.picker.take()
        else {
            return;
        };
        let mut added = 0usize;
        for ((name, start, end), pick) in holidays.into_iter().zip(selected.into_iter()) {
            if !pick {
                continue;
            }
            let exists = self.form.vacs.iter().any(|r| {
                r.name.trim() == name && r.start.trim() == start && r.end.trim() == end
            });
            if !exists {
                self.form.vacs.push(VacRow { name, start, end });
                added += 1;
            }
        }
        self.mark_form_dirty();
        self.set_status(&format!("已从校历添加 {added} 个假期（已自动去重）"));
    }

    fn remove_schedule_time(&mut self) {
        if let Some(idx) = self.selected_time {
            if idx < self.form.times.len() {
                self.form.times.remove(idx);
                self.selected_time = None;
                self.mark_form_dirty();
            }
        }
    }

    fn start_calendar_fetch(&mut self) {
        if self.calendar_busy {
            return;
        }
        self.calendar_busy = true;
        self.set_status("正在获取校历寒暑假…");
        let tx = self.tx.clone();
        thread::spawn(move || match academic_calendar::fetch_fzu_holidays(15.0) {
            Ok(cal) => {
                let items = cal
                    .holidays
                    .iter()
                    .map(|h| (h.name.clone(), h.start.to_string(), h.end.to_string()))
                    .collect();
                let _ = tx.send(Msg::CalendarDone {
                    title: cal.title.clone(),
                    source_url: cal.source_url.clone(),
                    items,
                });
            }
            Err(e) => {
                let _ = tx.send(Msg::CalendarError(e.0));
            }
        });
    }

    // ------------------------------------------------------------------ Token 获取
    fn spawn_login_worker(
        &mut self,
        username: String,
        password: String,
        sso_base: Option<String>,
        service: Option<String>,
        phone: String,
    ) {
        let (cmd_tx, cmd_rx) = mpsc::channel::<SmsCmd>();
        self.sms_cmd_tx = Some(cmd_tx);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let phone_opt = (!phone.trim().is_empty()).then_some(phone.as_str());
            let mut flow = match LoginFlow::new(
                &username,
                &password,
                sso_base.as_deref(),
                service.as_deref(),
                phone_opt,
            ) {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx.send(Msg::TokenError(e.message()));
                    return;
                }
            };
            match flow.start() {
                Ok(Some(token)) => {
                    let _ = tx.send(Msg::TokenDone(token));
                    return;
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = tx.send(Msg::TokenError(e.message()));
                    return;
                }
            }
            let Some(mut pending) = flow.pending.take() else {
                let _ = tx.send(Msg::TokenError(
                    "登录完成但既没有 Token，也没有进入短信验证".into(),
                ));
                return;
            };
            let _ = tx.send(Msg::SmsRequired {
                tip: pending.tip.clone(),
                phone: pending.phone.clone(),
                masked: pending.masked_phone(),
            });
            loop {
                let cmd = match cmd_rx.recv() {
                    Ok(c) => c,
                    Err(_) => return,
                };
                match cmd {
                    SmsCmd::Cancel => {
                        let _ = tx.send(Msg::SmsCancelled);
                        return;
                    }
                    SmsCmd::Send(new_phone) => {
                        match crate::login::validate_phone(&new_phone) {
                            Ok(p) => pending.phone = p,
                            Err(message) => {
                                let _ = tx.send(Msg::SmsSendError(message));
                                continue;
                            }
                        }
                        match pending.send_code() {
                            Ok((interval, expire)) => {
                                let _ = tx.send(Msg::SmsSent {
                                    interval,
                                    expire,
                                    masked: pending.masked_phone(),
                                });
                            }
                            Err(e) => {
                                let _ = tx.send(Msg::SmsSendError(e.message()));
                            }
                        }
                    }
                    SmsCmd::Verify { phone, code, trust } => {
                        match crate::login::validate_phone(&phone) {
                            Ok(p) => pending.phone = p,
                            Err(message) => {
                                let _ = tx.send(Msg::SmsRejected(message));
                                continue;
                            }
                        }
                        match pending.verify_with(&code, trust) {
                            Ok(token) => {
                                let _ = tx.send(Msg::TokenDone(token));
                                return;
                            }
                            Err(LoginError::SmsCodeRejected(m)) => {
                                let _ = tx.send(Msg::SmsRejected(m));
                            }
                            Err(e) => {
                                // 校验失败/换票失败/网络异常都保持弹窗打开，允许修改手机号或
                                // 重新输入验证码重试，不再直接关闭弹窗并弹出阻塞式错误框。
                                let _ = tx.send(Msg::SmsRejected(e.message()));
                            }
                        }
                    }
                }
            }
        });
    }

    fn start_token_refresh(&mut self) {
        if self.token_busy {
            return;
        }
        if self.edit_mode == EditMode::Raw && self.dirty_raw {
            self.warn_box(
                "高级编辑尚未保存",
                "请先保存或重新读取 YAML，再自动获取 Token。",
            );
            return;
        }
        let username = self.form.username.trim().to_string();
        let password = self.current_form_password();
        if username.is_empty() || password.is_empty() {
            self.warn_box("无法获取 Token", "请先填写学号和密码。");
            return;
        }
        let (sso_base, service) = self.logins_options();
        let phone = self.form.phone.trim().to_string();
        self.token_identity = Some((username.clone(), password.clone()));
        self.token_busy = true;
        self.token_button_text = "获取中…".into();
        self.set_status("正在使用学号密码获取 Token…");
        self.spawn_login_worker(username, password, sso_base, service, phone);
    }

    fn logins_options(&self) -> (Option<String>, Option<String>) {
        let mut sso_base = None;
        let mut service = None;
        if let Some(u) = self.cfg.get("user") {
            let lv = u.get("login_url").map(yaml_to_text).unwrap_or_default();
            if !lv.trim().is_empty() {
                sso_base = Some(lv.trim().to_string());
            }
            let sv = u.get("service_url").map(yaml_to_text).unwrap_or_default();
            if !sv.trim().is_empty() {
                service = Some(sv.trim().to_string());
            }
        }
        (sso_base, service)
    }

    fn start_token_refresh_for_run(&mut self, force: bool) -> bool {
        if self.token_busy {
            self.info_box("正在登录", "正在获取 Token，请稍候或先完成短信验证。");
            return false;
        }
        let username = get_path(&self.cfg, "user.username")
            .map(yaml_to_text_trim)
            .unwrap_or_default();
        let password = get_path(&self.cfg, "user.password")
            .map(yaml_to_text)
            .unwrap_or_default();
        if username.is_empty() || password.is_empty() {
            self.error_box(
                "无法登录",
                "获取免登 Token 需要学号密码，请先在账号中填写学号和密码。",
            );
            return false;
        }
        self.pending_run_force = Some(force);
        self.token_identity = None;
        self.token_busy = true;
        self.token_button_text = "获取中…".into();
        self.set_status("正在使用学号密码登录…");
        self.append_log(&format!(
            "\n=== 自动登录 {}（补充免登 Token）===\n",
            chrono::Local::now().format("%H:%M:%S")
        ));
        let (sso_base, service) = self.logins_options();
        let phone = get_path(&self.cfg, "user.phone")
            .map(yaml_to_text_trim)
            .unwrap_or_default();
        self.spawn_login_worker(username, password, sso_base, service, phone);
        true
    }

    fn sms_set_error(&mut self, message: &str) {
        if let Some(sms) = &mut self.sms {
            sms.status = message.to_string();
            sms.error = true;
            sms.sending = false;
            sms.verifying = false;
        }
        self.invalidate();
    }

    fn sms_phone_edited(&mut self) {
        if let Some(sms) = &mut self.sms {
            let was_sent = sms.sent;
            sms.sent = false;
            sms.sent_at = None;
            sms.error = false;
            sms.sending = false;
            sms.verifying = false;
            sms.status = if was_sent {
                "手机号已修改，请重新发送验证码".into()
            } else {
                String::new()
            };
        }
        self.invalidate();
    }

    fn sms_send(&mut self) {
        let Some(tx) = self.sms_cmd_tx.clone() else {
            return;
        };
        let Some(sms) = self.sms.as_ref() else {
            return;
        };
        if sms.sending || sms.verifying {
            return;
        }
        if let (true, Some(at), interval) = (sms.sent, sms.sent_at, sms.interval) {
            if interval > 0 && (at.elapsed().as_secs() as i64) < interval {
                return;
            }
        }
        let phone = match crate::login::validate_phone(&self.form.sms_phone) {
            Ok(p) => p,
            Err(message) => {
                self.sms_set_error(&message);
                return;
            }
        };
        self.form.sms_phone = phone.clone();
        let _ = tx.send(SmsCmd::Send(phone));
        if let Some(sms) = &mut self.sms {
            sms.sending = true;
            sms.error = false;
            sms.status = "正在发送验证码…".into();
        }
        self.invalidate();
    }

    fn sms_verify(&mut self) {
        let Some(tx) = self.sms_cmd_tx.clone() else {
            return;
        };
        let Some(sms) = self.sms.as_ref() else {
            return;
        };
        if sms.verifying || sms.sending {
            return;
        }
        if !sms.sent {
            self.sms_set_error("请先点击「发送验证码」，收到短信后再输入验证码确认");
            return;
        }
        let phone = match crate::login::validate_phone(&self.form.sms_phone) {
            Ok(p) => p,
            Err(message) => {
                self.sms_set_error(&message);
                return;
            }
        };
        let code = self.form.sms_code.trim().to_string();
        if code.is_empty() {
            self.sms_set_error("请先输入短信验证码");
            return;
        }
        if !code.chars().all(|c| c.is_ascii_digit()) {
            self.sms_set_error("验证码只能是数字");
            return;
        }
        let trust = sms.trust;
        self.form.sms_phone = phone.clone();
        let _ = tx.send(SmsCmd::Verify { phone, code, trust });
        if let Some(sms) = &mut self.sms {
            sms.verifying = true;
            sms.error = false;
            sms.status = "正在校验验证码…".into();
        }
        self.invalidate();
    }

    fn sms_cancel(&mut self) {
        if let Some(tx) = &self.sms_cmd_tx {
            let _ = tx.send(SmsCmd::Cancel);
        }
    }

    fn close_sms_dialog(&mut self) {
        self.sms = None;
        self.sms_deadline = None;
        self.sms_cmd_tx = None;
    }

    fn finish_token_refresh(&mut self, token: &str, error: &str) -> bool {
        self.close_sms_dialog();
        self.token_busy = false;
        self.token_button_text = "自动获取 Token".into();
        self.sms_timeout_hit = false;
        let auto_after = self.sms_auto_checkin;
        self.sms_auto_checkin = false;
        if !error.is_empty() {
            self.token_identity = None;
            if let Some(force) = self.pending_run_force.take() {
                if self.current_fmaa_mode() == "fallback" {
                    self.set_status("登录未完成，已改用 FMAA 兜底");
                    self.append_log(&format!(
                        "[登录] 自动登录失败：{error}\n[FMAA] 未完成短信验证，关闭界面并改用 FMAA 兜底。\n"
                    ));
                    self.start_fmaa_fallback_after_sms(force);
                    return false;
                }
                self.set_status("登录失败，本次签到未开始");
                self.append_log(&format!("[登录] 失败：{error}\n"));
                self.error_box("自动登录失败", error);
            } else {
                self.set_status("Token 自动获取失败");
                self.error_box("Token 自动获取失败", error);
            }
            return false;
        }
        if self.pending_run_force.is_some() {
            return self.finish_token_for_run(token);
        }
        let current = (
            self.form.username.trim().to_string(),
            self.current_form_password(),
        );
        if self.token_identity.as_ref() != Some(&current) {
            self.token_identity = None;
            self.set_status("登录期间账号信息已修改，请重新获取 Token");
            self.warn_box("账号信息已修改", "登录期间学号或密码发生变化，请重新获取 Token。");
            return false;
        }
        self.token_identity = None;
        // 弹窗里修正过手机号且用它成功通过短信验证时，把新手机号写回配置，
        // 避免下次仍提示旧号码对应的二次验证。
        if let Ok(phone) = crate::login::validate_phone(&self.form.sms_phone) {
            self.form.phone = phone;
        }
        let result = (|| -> Result<PathBuf, String> {
            let mut cfg = self.form_to_config()?;
            set_path(&mut cfg, "user.token", Value::String(token.to_string()));
            let (errors, _) = config_store::validate_config(&cfg);
            if !errors.is_empty() {
                return Err(errors.join("\n"));
            }
            let backup = config_store::save_config(
                &self.config_path,
                &cfg,
                Some(&self.original_text),
            )
            .map_err(|e| e.0)?;
            let payload = config_store::dump_config(&cfg);
            let mut display = cfg;
            crate::config::decrypt_phone_value(&mut display);
            self.cfg = display;
            self.original_text = payload;
            Ok(backup)
        })();
        let backup = match result {
            Ok(b) => b,
            Err(e) => {
                self.set_status("Token 已获取，但配置无法保存");
                self.error_box("无法保存配置", &e);
                return false;
            }
        };
        self.reveal = false;
        self.edit_mode = EditMode::Form;
        let cfg = self.cfg.clone();
        self.populate_form(&cfg);
        self.populate_raw(true);
        self.clear_dirty_flags();
        self.refresh_summary();
        self.config_state = "Token 已自动更新".into();
        self.set_status("Token 已自动获取并保存");
        let name = backup
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let suffix = if name == "unchanged" || name.is_empty() {
            String::new()
        } else {
            format!("\n备份：{name}")
        };
        self.show_toast(&format!("Token 已自动获取并保存{suffix}"), Level::Ok);
        if auto_after {
            self.set_status("Token 已更新，正在自动补签…");
            self.append_log("[登录] Token 已更新，自动补签一次。\n");
            self.start_run(true, true, true, false);
        }
        true
    }

    fn finish_token_for_run(&mut self, token: &str) -> bool {
        let force = self.pending_run_force.take().unwrap_or(false);
        self.close_sms_dialog();
        self.token_busy = false;
        self.token_button_text = "自动获取 Token".into();
        self.token_identity = None;
        let mut cfg = self.cfg.clone();
        if let Ok(phone) = crate::login::validate_phone(&self.form.sms_phone) {
            self.form.phone = phone.clone();
            set_path(&mut cfg, "user.phone", Value::String(phone));
        }
        set_path(&mut cfg, "user.token", Value::String(token.to_string()));
        crate::config::encrypt_phone_value(&mut cfg);
        let payload = config_store::dump_config(&cfg);
        let backup =
            match config_store::save_config(&self.config_path, &cfg, Some(&self.original_text)) {
                Ok(b) => b,
                Err(e) => {
                    self.set_status("登录成功，但 Token 无法保存");
                    self.append_log(&format!("[登录] Token 写入失败：{}\n", e.0));
                    self.error_box("无法保存 Token", &e.0);
                    return false;
                }
            };
        let mut display = cfg;
        crate::config::decrypt_phone_value(&mut display);
        self.cfg = display;
        self.original_text = payload;
        let parsed = self.cfg.clone();
        self.populate_form(&parsed);
        self.populate_raw(true);
        self.clear_dirty_flags();
        self.refresh_summary();
        self.config_state = "Token 已自动更新".into();
        self.set_status("登录成功，正在继续签到…");
        self.append_log("[登录] 学号密码验证成功，Token 已更新，继续签到。\n");
        let name = backup
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if !name.is_empty() && name != "unchanged" {
            self.append_log(&format!("[登录] 配置备份：{name}\n"));
        }
        self.start_run(force, false, true, false);
        true
    }

    fn cancelled_sms(&mut self) {
        let pending_run = self.pending_run_force.take();
        let timed_out = self.sms_timeout_hit;
        self.sms_timeout_hit = false;
        self.sms_auto_checkin = false;
        self.close_sms_dialog();
        self.token_busy = false;
        self.token_button_text = "自动获取 Token".into();
        self.token_identity = None;
        if let Some(force) = pending_run {
            if self.current_fmaa_mode() == "fallback" {
                if timed_out {
                    self.set_status("验证码等待超时（2 分钟），关闭界面并改用 FMAA 兜底");
                    self.append_log("[登录] 验证码等待超时（2 分钟），关闭界面并改用 FMAA 兜底。\n");
                } else {
                    self.set_status("未完成短信验证，改用 FMAA 兜底");
                    self.append_log("[登录] 已取消验证码验证，改用 FMAA 兜底。\n");
                }
                self.start_fmaa_fallback_after_sms(force);
                return;
            }
        }
        if timed_out {
            self.set_status("验证码等待超时（3 分钟），本次未签到");
            self.append_log("[登录] 验证码等待超时，本次未签到。\n");
            self.show_toast("验证码等待超时，本次未签到", Level::Warn);
            return;
        }
        if pending_run.is_some() {
            self.set_status("已取消登录，本次签到未开始");
            self.append_log("[登录] 已取消，本次签到未开始。\n");
            self.show_toast("已取消登录", Level::Warn);
            return;
        }
        self.set_status("已取消获取 Token");
        self.show_toast("已取消获取 Token", Level::Warn);
    }

    fn maybe_handle_sms_request(&mut self) {
        let path = core_app::sms_login_request_path(&self.root);
        if !path.is_file() {
            return;
        }
        let content = fs::read_to_string(&path).unwrap_or_default();
        let _ = fs::remove_file(&path);
        let data: serde_json::Value = match serde_json::from_str(&content) {
            Ok(v) => v,
            Err(_) => return,
        };
        let created = data
            .get("created")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0.0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        if now - created > 120.0 {
            self.set_status("验证码请求已过期，请手动获取 Token");
            self.append_log("[登录] 验证码请求已超过 2 分钟，已忽略。\n");
            return;
        }
        if self.token_busy {
            return;
        }
        if self.current_fmaa_mode() == "fallback" {
            self.set_status("FMAA 兜底模式：计划任务不打开验证窗口");
            self.append_log("[登录] 已忽略计划任务的短信验证请求（FMAA 兜底模式不打开验证窗口）。\n");
            return;
        }
        if self.edit_mode == EditMode::Raw && self.dirty_raw {
            self.set_status("有未保存的 YAML 修改，已忽略自动登录");
            return;
        }
        let username = self.form.username.trim().to_string();
        let password = self.current_form_password();
        if username.is_empty() || password.is_empty() {
            self.set_status("自动登录需要先在配置中填写学号和密码");
            self.append_log("[登录] 收到验证码请求，但配置缺少学号密码。\n");
            return;
        }
        self.show_from_tray();
        self.show_page(Page::Config);
        self.sms_timeout_hit = false;
        self.sms_auto_checkin = true;
        self.set_status("计划任务需要验证码：正在自动登录…");
        self.append_log("\n=== 计划任务请求短信验证 ===\n");
        self.start_token_refresh();
        if !self.token_busy {
            self.sms_auto_checkin = false;
        }
    }

    // ------------------------------------------------------------------ 刷新摘要与徽标
    pub fn refresh_summary(&mut self) {
        self.invalidate();
    }

    /// 今日状态徽标：(文本, 背景色键, 前景色键, 状态码)
    pub fn today_badge(&self) -> (String, &'static str, &'static str, String) {
        let now = now_cn();
        let today = now.format("%Y-%m-%d").to_string();
        if let Some(rec) = &self.settings.last_checkin {
            if rec.date == today {
                if let Some((label, soft, color)) = checkin_status_style(&rec.status) {
                    let text = format!("{label} {}", rec.time).trim().to_string();
                    return (text, soft, color, rec.status.clone());
                }
            }
        }
        let (errors, _) = config_store::validate_config(&self.cfg);
        if !errors.is_empty() {
            (
                "待完善".into(),
                "warn_soft",
                "warn",
                String::new(),
            )
        } else {
            ("配置就绪".into(), "ok_soft", "ok", String::new())
        }
    }

    fn apply_today_badge(&mut self) {
        self.invalidate();
    }

    fn refresh_last_checkin_from_disk(&mut self) {
        if let Ok(disk) = fs::read_to_string(preferences::settings_path(&self.root)) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&disk) {
                let parsed = preferences::parse_settings_value(&value);
                if parsed.last_checkin != self.settings.last_checkin {
                    self.settings.last_checkin = parsed.last_checkin;
                }
                if parsed.scheduled_tasks != self.settings.scheduled_tasks {
                    self.settings.scheduled_tasks = parsed.scheduled_tasks;
                }
            }
        }
        self.apply_today_badge();
    }

    pub fn stat_values(&self) -> [String; 4] {
        let summary: BTreeMap<String, String> = config_store::safe_summary(&self.cfg);
        let auth = summary.get("auth").cloned().unwrap_or_default();
        let window = summary.get("window").cloned().unwrap_or_default();
        let notify_raw = summary.get("notify").cloned().unwrap_or_default();
        let notify = notify_label(&notify_raw).to_string();
        let scheduled = self.scheduled_state_text(false);
        [auth, window, scheduled, notify]
    }

    pub fn scheduled_state_text(&self, prefix: bool) -> String {
        let mut times: Vec<String> = self
            .settings
            .scheduled_tasks
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        times.sort();
        let body = if times.is_empty() {
            "未安装".to_string()
        } else {
            times.join("、")
        };
        if prefix {
            format!("当前计划时间：{body}")
        } else {
            body
        }
    }

    // ------------------------------------------------------------------ 页面切换
    pub fn show_page(&mut self, page: Page) {
        self.page = page;
        self.focus = None;
        match page {
            Page::Overview => self.refresh_last_checkin_from_disk(),
            Page::Fmaa => {
                if self.fmaa_detect_pending || self.fmaa_addresses.is_empty() {
                    self.start_fmaa_detect();
                }
            }
            _ => {}
        }
        self.invalidate();
    }

    fn start_fmaa_detect(&mut self) {
        if self.fmaa_detect_pending {
            return;
        }
        self.fmaa_detect_pending = true;
        let tx = self.tx.clone();
        let cfg = self.fmaa_settings_value();
        thread::spawn(move || {
            let info = std::panic::catch_unwind(|| fmaa::detect(&cfg)).unwrap_or_default();
            let _ = tx.send(Msg::FmaaDetectDone(info));
        });
    }

    fn current_fmaa_mode(&self) -> String {
        get_path(&self.cfg, "fmaa.mode")
            .map(yaml_to_text_trim)
            .unwrap_or_else(|| "disabled".into())
    }

    fn sms_wait_seconds(&self) -> u64 {
        if self.current_fmaa_mode() == "fallback" && self.pending_run_force.is_some() {
            120
        } else {
            180
        }
    }

    /// 自动检测开启时把检测到的连接地址、ADB 路径、MuMu 安装路径显示并保存到 config.yaml；
    /// 只更新 fmaa 相关键，不清空已有值、也不改动用户正在编辑的其他表单字段。
    fn apply_fmaa_detect(&mut self, info: &fmaa::DetectInfo) {
        if !self.fmaa_auto_detect {
            return;
        }
        if !info.address.trim().is_empty() {
            self.form.fmaa_address = info.address.trim().to_string();
        }
        if !info.adb.trim().is_empty() {
            self.form.fmaa_adb = info.adb.trim().to_string();
        }
        if !info.mumu.trim().is_empty() {
            self.form.fmaa_mumu = info.mumu.trim().to_string();
        }
        let (mut cfg, _) = match config_store::read_config(&self.config_path) {
            Ok(pair) => pair,
            Err(_) => (self.cfg.clone(), self.original_text.clone()),
        };
        set_path(&mut cfg, "fmaa.auto_detect", Value::Bool(true));
        if !self.form.fmaa_address.trim().is_empty() {
            set_path(
                &mut cfg,
                "fmaa.address",
                Value::String(self.form.fmaa_address.trim().into()),
            );
        }
        if !self.form.fmaa_adb.trim().is_empty() {
            set_path(
                &mut cfg,
                "fmaa.adb_path",
                Value::String(self.form.fmaa_adb.trim().into()),
            );
        }
        if !self.form.fmaa_mumu.trim().is_empty() {
            set_path(
                &mut cfg,
                "fmaa.mumu_path",
                Value::String(self.form.fmaa_mumu.trim().into()),
            );
        }
        crate::config::encrypt_phone_value(&mut cfg);
        let payload = config_store::dump_config(&cfg);
        match config_store::save_config(&self.config_path, &cfg, Some(&self.original_text)) {
            Ok(_) => {
                let mut display = cfg;
                crate::config::decrypt_phone_value(&mut display);
                self.cfg = display;
                self.original_text = payload;
                self.refresh_summary();
                if !info.address.is_empty() || !info.adb.is_empty() || !info.mumu.is_empty() {
                    self.set_status("已自动检测连接配置并保存");
                }
            }
            Err(e) => {
                self.append_log(&format!("[FMAA] 保存自动检测配置失败：{}\n", e.0));
            }
        }
    }

    fn start_fmaa_fallback_after_sms(&mut self, force: bool) {
        self.set_status("验证码未完成，正在关闭界面并改用 FMAA 兜底…");
        self.append_log("[FMAA] 验证码未完成，关闭界面并改用 FMAA 兜底签到。\n");
        if !self.hwnd.is_null() {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.on_window_hidden();
        self.fmaa_direct_once = true;
        if !self.start_run(force, true, true, false) {
            self.fmaa_direct_once = false;
        }
    }

    pub fn fmaa_settings_value(&self) -> Value {
        let mut fmaa_map = self
            .cfg
            .get("fmaa")
            .and_then(Value::as_mapping)
            .cloned()
            .unwrap_or_default();
        let put = |m: &mut Mapping, k: &str, v: Value| {
            m.insert(Value::String(k.into()), v);
        };
        put(&mut fmaa_map, "mode", Value::String(self.fmaa_mode.clone()));
        put(&mut fmaa_map, "login", Value::String(self.fmaa_login.clone()));
        put(
            &mut fmaa_map,
            "instance",
            Value::String(self.form.fmaa_instance.trim().into()),
        );
        put(
            &mut fmaa_map,
            "address",
            Value::String(self.form.fmaa_address.trim().into()),
        );
        put(
            &mut fmaa_map,
            "adb_path",
            Value::String(self.form.fmaa_adb.trim().into()),
        );
        put(
            &mut fmaa_map,
            "mumu_path",
            Value::String(self.form.fmaa_mumu.trim().into()),
        );
        put(&mut fmaa_map, "auto_detect", Value::Bool(self.fmaa_auto_detect));
        put(
            &mut fmaa_map,
            "launch_on_failure",
            Value::Bool(self.fmaa_launch_on_failure),
        );
        put(
            &mut fmaa_map,
            "restart_adb_server",
            Value::Bool(self.fmaa_restart_server),
        );
        put(
            &mut fmaa_map,
            "restart_adb_process",
            Value::Bool(self.fmaa_restart_process),
        );
        put(
            &mut fmaa_map,
            "minimize_emulator",
            Value::Bool(self.fmaa_minimize),
        );
        put(
            &mut fmaa_map,
            "shutdown_after",
            Value::Bool(self.fmaa_shutdown),
        );
        let mut outer = Mapping::new();
        outer.insert(Value::String("fmaa".into()), Value::Mapping(fmaa_map));
        Value::Mapping(outer)
    }

    fn test_fmaa_connection(&mut self) {
        if self.fmaa_testing {
            return;
        }
        if self.run_running {
            self.info_box("正在运行", "已有一个签到任务正在运行，请等待结束后再测试。");
            return;
        }
        self.fmaa_testing = true;
        self.fmaa_status = "正在连接 MuMu…".into();
        let tx = self.tx.clone();
        let cfg = self.fmaa_settings_value();
        thread::spawn(move || {
            let result = fmaa::probe(&cfg).map_err(|e| e.0);
            let _ = tx.send(Msg::FmaaProbeDone(result));
        });
    }

    fn finish_fmaa_probe(&mut self, result: Result<fmaa::ProbeResult, String>) {
        self.fmaa_testing = false;
        match result {
            Err(error) => {
                let message = if error.is_empty() {
                    "截图测试没有返回结果".to_string()
                } else {
                    error
                };
                self.fmaa_status = format!("连接失败：{message}");
                self.fmaa_timing = FMAA_TIMING_IDLE.into();
                self.append_log(&format!("[FMAA] 截图测试失败：{message}\n"));
                self.show_toast("FMAA 连接失败，详情见运行日志", Level::Error);
            }
            Ok(result) => {
                if result.timings.is_empty() {
                    self.fmaa_testing = true;
                    self.finish_fmaa_probe(Err("截图测试没有返回结果".into()));
                    return;
                }
                let min = result.timings.iter().cloned().fold(f64::INFINITY, f64::min);
                let max = result
                    .timings
                    .iter()
                    .cloned()
                    .fold(f64::NEG_INFINITY, f64::max);
                let avg = result.timings.iter().sum::<f64>() / result.timings.len() as f64;
                let (w, h) = result.size;
                let text = format!("最短 {min:.0} / 平均 {avg:.0} / 最长 {max:.0} ms · {w}×{h}");
                let serial = result.serial.clone().unwrap_or_else(|| "未知设备".into());
                self.fmaa_timing = text.clone();
                self.fmaa_status = format!(
                    "已连接 {serial}，{}",
                    if result.installed {
                        "智汇福大已安装"
                    } else {
                        "未安装智汇福大"
                    }
                );
                self.append_log(&format!("[FMAA] 截图测试 {serial}：{text}\n"));
                if result.installed {
                    self.show_toast("FMAA 连接正常", Level::Ok);
                } else {
                    self.show_toast("FMAA 已连接，但未安装智汇福大", Level::Warn);
                }
            }
        }
    }

    fn choose_fmaa_adb(&mut self) {
        let adb = self.form.fmaa_adb.trim().to_string();
        let mumu = self.form.fmaa_mumu.trim().to_string();
        let initial = if !adb.is_empty() { adb } else { mumu };
        let initial_dir = if Path::new(&initial).is_dir() {
            initial
        } else {
            std::env::var("ProgramFiles").unwrap_or_default()
        };
        if let Some(path) = pick_file(self.hwnd, "选择 adb.exe", "ADB 程序", "adb.exe", &initial_dir) {
            self.form.fmaa_adb = path;
            self.mark_form_dirty();
        }
    }

    fn choose_fmaa_mumu(&mut self) {
        let initial = self.form.fmaa_mumu.trim().to_string();
        let initial_dir = if Path::new(&initial).is_dir() {
            initial
        } else {
            let pf = std::env::var("ProgramFiles").unwrap_or_default();
            format!("{pf}\\Netease")
        };
        if let Some(path) = pick_folder(self.hwnd, "选择 MuMu 安装目录", &initial_dir) {
            self.form.fmaa_mumu = path;
            self.mark_form_dirty();
        }
    }

    // ------------------------------------------------------------------ 运行引擎
    pub fn start_run(
        &mut self,
        force: bool,
        auto: bool,
        preauthenticated: bool,
        preview: bool,
    ) -> bool {
        if self.run_running {
            if !auto {
                self.info_box("正在运行", "已有一个签到任务正在运行，请等待完成或先停止。");
            }
            return false;
        }
        if self.token_busy {
            if !auto {
                self.info_box("正在登录", "正在获取 Token，请稍候或先完成短信验证。");
            }
            return false;
        }
        if self.is_dirty() && !auto {
            let action = if preview { "预演" } else { "签到" };
            if !self.ask_yes_no(
                &format!("保存并{action}"),
                &format!("检测到配置尚未保存。是否先保存，再继续{action}？"),
            ) {
                return false;
            }
            self.show_page(Page::Config);
            if !self.save_active_config() {
                return false;
            }
        }
        let (mut errors, _warnings) = config_store::validate_config(&self.cfg);
        if preview {
            errors.retain(|e| e.starts_with("FMAA"));
        }
        if !errors.is_empty() {
            if auto {
                self.append_log(&format!(
                    "[auto] 配置不可用，跳过本次自动签到：\n{}\n",
                    errors.join("\n")
                ));
                return false;
            }
            self.error_box("配置不可用", &errors.join("\n"));
            return false;
        }
        if let Err(e) = crate::desktop::local_source::verify_local_overrides(&self.root, None) {
            let message = e.to_string();
            if auto {
                self.append_log(&format!(
                    "[auto] 本地覆盖层检查失败，跳过本次自动签到：{message}\n"
                ));
                return false;
            }
            self.error_box("本地覆盖层缺失", &message);
            return false;
        }
        let fmaa_mode = get_path(&self.cfg, "fmaa.mode")
            .map(yaml_to_text_trim)
            .unwrap_or_else(|| "disabled".into());
        if !preauthenticated && !preview && fmaa_mode == "disabled" {
            let reason = self.login_refresh_reason();
            if !reason.is_empty() {
                if auto {
                    self.append_log(
                        "[auto] 缺少可用 Token，自动签到需要先手动登录一次；本次跳过。\n",
                    );
                    return false;
                }
                return self.start_token_refresh_for_run(force);
            }
        }
        let mut cmd = match crate::desktop::engine::engine_command(&self.root, &self.config_path) {
            Ok(c) => c,
            Err(message) => {
                if auto {
                    self.append_log(&format!("[auto] 无法启动签到引擎：{message}\n"));
                    return false;
                }
                self.error_box("无法启动", &message);
                return false;
            }
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if preview {
            cmd.env("FZU_FMAA_PREVIEW", "1");
        } else {
            cmd.env_remove("FZU_FMAA_PREVIEW");
        }
        if force {
            cmd.env("CHECKIN_FORCE", "1");
        } else {
            cmd.env_remove("CHECKIN_FORCE");
        }
        if auto {
            cmd.env("CHECKIN_AUTO", "1");
        } else {
            cmd.env_remove("CHECKIN_AUTO");
        }
        if self.fmaa_direct_once {
            cmd.env("FZU_FMAA_DIRECT", "1");
        } else {
            cmd.env_remove("FZU_FMAA_DIRECT");
        }
        self.fmaa_direct_once = false;
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let message = e.to_string();
                if auto {
                    self.append_log(&format!("[auto] 无法启动签到引擎：{message}\n"));
                    return false;
                }
                self.error_box("无法启动", &message);
                return false;
            }
        };
        self.active_run_auto = auto;
        self.active_run_force = force;
        self.run_needs_sms = false;
        self.run_preview = preview;
        self.run_stopping = false;
        self.run_outcome_ok = false;
        self.run_outcome_status = None;
        self.run_running = true;
        self.run_state = if preview {
            "正在预演 FMAA".into()
        } else if force {
            "正在运行：强制立即签到".into()
        } else {
            "正在运行：按当前计划判断".into()
        };
        self.set_status(if preview {
            "预演将在提交前停止"
        } else {
            "签到任务运行中"
        });
        if preview {
            self.append_log(&format!(
                "\n=== FMAA 预演 {} ===\n",
                chrono::Local::now().format("%H:%M:%S")
            ));
        } else if !auto {
            self.append_log(&format!(
                "\n=== {} {} ===\n",
                if force {
                    "强制立即签到"
                } else {
                    "按计划运行"
                },
                chrono::Local::now().format("%H:%M:%S")
            ));
        }
        self.append_log("引擎：本地覆盖层 local-src/main.py（优先）+ 嵌套上游模块 fzu-auto-checkin-main/src（Python）\n");
        let tx = self.tx.clone();
        // 先启动 stdout/stderr 读取线程，记录句柄；退出轮询线程必须在两个读取
        // 线程都读到 EOF 后再发送 EngineExit，否则引擎最后几行日志会先于退出事件
        // 丢失（通道 FIFO 只保证单个发送者内部的顺序，不保证跨线程顺序）。
        let mut readers = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            let t = tx.clone();
            readers.push(thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = t.send(Msg::Log(format!("{line}\n")));
                }
            }));
        }
        if let Some(stderr) = child.stderr.take() {
            let t = tx.clone();
            readers.push(thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = t.send(Msg::Log(format!("{line}\n")));
                }
            }));
        }
        let shared = Arc::new(Mutex::new(child));
        self.engine = Some(shared.clone());
        thread::spawn(move || {
            let code = loop {
                thread::sleep(Duration::from_millis(60));
                match shared.lock() {
                    Ok(mut child) => match child.try_wait() {
                        Ok(Some(status)) => break status.code().unwrap_or(0),
                        Ok(None) => {}
                        Err(_) => break 1,
                    },
                    Err(_) => break 1,
                }
            };
            // 进程已退出，管道写端关闭；等待读取线程把剩余行全部送入队列（EOF）。
            for h in readers {
                let _ = h.join();
            }
            let _ = tx.send(Msg::EngineExit(code));
        });
        true
    }

    fn stop_run(&mut self) {
        if !self.run_running {
            return;
        }
        self.run_stopping = true;
        self.run_state = "正在停止…".into();
        self.set_status("正在停止签到任务…");
        if let Some(engine) = &self.engine {
            if let Ok(mut child) = engine.lock() {
                let _ = child.kill();
            }
        }
    }

    fn handle_engine_exit(&mut self, code: i32) {
        let auto_run = self.active_run_auto;
        let force = self.active_run_force;
        let needs_sms = self.run_needs_sms;
        let stopped = self.run_stopping;
        let completed = self.run_outcome_ok;
        let outcome_status = self.run_outcome_status;
        self.active_run_auto = false;
        self.active_run_force = false;
        self.run_needs_sms = false;
        self.run_stopping = false;
        self.run_outcome_ok = false;
        self.run_outcome_status = None;
        self.engine = None;
        self.run_running = false;
        self.run_state = format!("任务已结束，退出码 {code}");
        let reloaded = self.reload_config_after_engine_exit();
        self.set_status(if reloaded {
            "签到任务已结束，已同步引擎更新后的配置"
        } else {
            "签到任务已结束"
        });
        if self.run_preview {
            self.run_preview = false;
            self.refresh_summary();
            self.set_status(if stopped {
                "预演已停止"
            } else if code == 0 {
                "预演完成"
            } else {
                "预演失败，请查看日志"
            });
            return;
        }
        if !stopped && needs_sms && self.sms.is_none() && !self.token_busy {
            let mode = self.current_fmaa_mode();
            if mode == "disabled" || mode == "fallback" {
                self.set_status("登录需要短信验证，正在打开验证窗口…");
                self.append_log("[登录] 签到引擎需要短信验证，准备打开验证窗口。\n");
                self.show_from_tray();
                self.show_page(Page::Config);
                if self.start_token_refresh_for_run(force) {
                    return;
                }
            }
        }
        let result_status = if stopped {
            Some("stopped")
        } else if completed {
            Some(outcome_status.unwrap_or("success"))
        } else if outcome_status == Some("failed") || code != 0 {
            Some("failed")
        } else {
            None
        };
        if let Some(status) = result_status {
            self.record_last_checkin(status);
        } else {
            self.apply_today_badge();
        }
        if auto_run && result_status == Some("success") && self.settings.shutdown_after_checkin {
            self.schedule_system_shutdown();
        }
        if !stopped {
            self.schedule_exit_after_checkin(auto_run, completed);
        }
    }

    fn reload_config_after_engine_exit(&mut self) -> bool {
        let (cfg, text) = match config_store::read_config(&self.config_path) {
            Ok(v) => v,
            Err(_) => return false,
        };
        if text == self.original_text {
            return false;
        }
        if !self.is_dirty() {
            self.load_config_into_ui(false);
            return true;
        }
        let token = match cfg.get("user").and_then(|u| u.get("token")) {
            Some(v) => yaml_to_text(v),
            None => return false,
        };
        let ui_token = self.form.token.trim().to_string();
        if !ui_token.is_empty() && ui_token != config_store::MASK {
            return false;
        }
        if !self.cfg.is_mapping() {
            self.cfg = Value::Mapping(Mapping::new());
        }
        set_path(&mut self.cfg, "user.token", Value::String(token.clone()));
        self.original_text = text;
        self.form.token = if token.is_empty() {
            String::new()
        } else {
            config_store::MASK.to_string()
        };
        true
    }

    fn record_last_checkin(&mut self, status: &str) {
        if !matches!(status, "success" | "vacation" | "failed" | "stopped") {
            return;
        }
        let now = chrono::Local::now();
        self.settings.last_checkin = Some(preferences::CheckinRecord {
            date: now.format("%Y-%m-%d").to_string(),
            time: now.format("%H:%M").to_string(),
            status: status.to_string(),
        });
        let _ = preferences::save_settings(&self.root, &self.settings);
        self.apply_today_badge();
        self.invalidate();
    }

    fn schedule_system_shutdown(&mut self) {
        if core_app::request_system_shutdown(120) {
            self.set_status("签到成功：120 秒后关机");
            self.append_log("[关机] 签到成功，已安排 120 秒后关机；运行 shutdown /a 可取消。\n");
            self.show_toast(
                "签到成功，120 秒后关机；运行 shutdown /a 可取消",
                Level::Warn,
            );
        } else {
            self.set_status("签到成功，但关机命令执行失败");
            self.append_log("[关机] 签到成功，但关机命令执行失败。\n");
        }
    }

    fn schedule_exit_after_checkin(&mut self, auto_run: bool, completed: bool) {
        let mode = self.settings.quit_after_checkin.as_str();
        if mode == "never" || (mode == "auto" && !auto_run) {
            return;
        }
        if mode == "auto" && !completed {
            self.append_log("[退出] 本次未确认签到完成，保留程序等待后续计划。\n");
            return;
        }
        if self.auto_exit_at.is_some() {
            return;
        }
        if self.is_dirty() {
            self.append_log("[退出] 检测到未保存修改，已取消签到后自动退出。\n");
            return;
        }
        self.append_log("[退出] 签到任务已结束，程序即将自动退出。\n");
        if self.tray_available && self.settings.tray_notifications && !self.hwnd.is_null() {
            super::tray_notify(
                self.hwnd,
                "福大晚点名",
                "签到任务已结束，程序即将自动退出。",
                false,
            );
        }
        self.auto_exit_at = Some(Instant::now() + Duration::from_millis(1500));
    }

    fn quit_after_checkin_tick(&mut self) {
        let Some(due) = self.auto_exit_at else {
            return;
        };
        if Instant::now() < due {
            return;
        }
        if self.run_running {
            self.auto_exit_at = Some(Instant::now() + Duration::from_millis(1000));
            return;
        }
        self.auto_exit_at = None;
        if self.update_busy {
            self.append_log("[退出] 更新正在进行，已取消签到后自动退出。\n");
            return;
        }
        if self.is_dirty() {
            self.append_log("[退出] 检测到未保存修改，已取消签到后自动退出。\n");
            return;
        }
        self.exiting = true;
        if !self.hwnd.is_null() {
            unsafe {
                PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
            }
        }
    }

    // ------------------------------------------------------------------ 自动调度
    fn scheduler_tick(&mut self) {
        if self.run_running || self.token_busy {
            return;
        }
        let now = now_cn();
        let done: HashSet<String> = self.settings.auto_done.iter().cloned().collect();
        let candidate = core_app::maybe_auto_run(
            &self.cfg,
            &self.settings,
            now,
            &mut self.slots_cache,
            &mut self.slots_day,
            &done,
        );
        if let Some(run) = candidate {
            if self.start_run(true, true, false, false) {
                core_app::mark_auto_done(&self.root, &mut self.settings, &run.key);
                self.append_log(&format!(
                    "\n=== 自动签到 {}（计划 {}）===\n",
                    now.format("%Y-%m-%d %H:%M:%S"),
                    run.target.format("%H:%M")
                ));
            }
        }
    }

    // ------------------------------------------------------------------ 关于页设置
    fn save_preferences(&mut self) {
        if let Ok(v) = self.form.opacity.trim().parse::<f64>() {
            self.opacity = v.clamp(0.75, 1.0);
        } else {
            self.opacity = 1.0;
        }
        self.form.opacity = format!("{:.2}", self.opacity);
        self.settings.silent_start = self.set_silent_start;
        self.settings.minimize_to_tray = self.set_minimize_to_tray;
        self.settings.confirm_exit = self.set_confirm_exit;
        self.settings.tray_notifications = self.set_tray_notifications;
        self.settings.autostart = self.set_autostart;
        self.settings.autostart_time_limit = self.set_autostart_time_limit;
        self.settings.check_updates_on_start = self.set_check_updates_on_start;
        self.settings.shutdown_after_checkin = self.set_shutdown_after_checkin;
        self.settings.startup_page = self.startup_page.clone();
        self.settings.quit_after_checkin = self.quit_after.clone();
        self.settings.window_opacity = self.opacity;
        self.settings.theme = if self.dark { "dark".into() } else { "light".into() };
        // 系统计划任务可能已写入更新的签到结果，保存偏好前先从磁盘同步。
        if let Ok(disk) = fs::read_to_string(preferences::settings_path(&self.root)) {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&disk) {
                let parsed = preferences::parse_settings_value(&value);
                if parsed.last_checkin != self.settings.last_checkin {
                    self.settings.last_checkin = parsed.last_checkin;
                }
                if parsed.scheduled_tasks != self.settings.scheduled_tasks {
                    self.settings.scheduled_tasks = parsed.scheduled_tasks;
                }
            }
        }
        if let Err(e) = preferences::save_settings(&self.root, &self.settings) {
            self.error_box("设置保存失败", &e.to_string());
            return;
        }
        self.apply_window_preferences();
        self.set_status("自定义设置已保存");
        self.show_toast("自定义设置已保存", Level::Ok);
        self.invalidate();
    }

    fn toggle_autostart(&mut self) {
        let desired = !self.set_autostart;
        match autostart::set_enabled(desired) {
            Ok(()) => {
                self.set_autostart = desired;
                self.save_preferences();
                self.show_toast(
                    if desired {
                        "已开启开机自启"
                    } else {
                        "已关闭开机自启"
                    },
                    Level::Ok,
                );
            }
            Err(e) => {
                self.error_box("开机自启设置失败", &e);
            }
        }
    }

    fn toggle_setting(&mut self, key: &str) {
        match key {
            "silent_start" => self.set_silent_start = !self.set_silent_start,
            "minimize_to_tray" => self.set_minimize_to_tray = !self.set_minimize_to_tray,
            "confirm_exit" => self.set_confirm_exit = !self.set_confirm_exit,
            "tray_notifications" => self.set_tray_notifications = !self.set_tray_notifications,
            "autostart_time_limit" => {
                self.set_autostart_time_limit = !self.set_autostart_time_limit
            }
            "check_updates_on_start" => {
                self.set_check_updates_on_start = !self.set_check_updates_on_start
            }
            "shutdown_after_checkin" => {
                self.set_shutdown_after_checkin = !self.set_shutdown_after_checkin
            }
            _ => {}
        }
        self.save_preferences();
    }

    fn toggle_theme(&mut self) {
        self.dark = !self.dark;
        self.save_preferences();
        super::apply_title_bar_theme(self.hwnd, self.dark);
    }

    fn install_scheduled_tasks(&mut self) {
        if self.is_dirty() {
            self.info_box("先保存配置", "请先保存配置，再安装计划任务。");
            return;
        }
        let times: Vec<String> = match get_path(&self.cfg, "checkin.schedule.times") {
            Some(Value::Sequence(items)) => items
                .iter()
                .filter_map(|v| {
                    let t = yaml_to_text_trim(v);
                    task_scheduler::as_time(&t).ok().map(task_scheduler::clock)
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut times = times;
        if times.is_empty() {
            times = vec!["21:35".into()];
        }
        times.sort();
        times.dedup();
        let text = format!(
            "将创建每天 {} 个计划任务，到点强制执行签到：{}；强制执行不受签到窗口、时间抖动与迟到容忍限制。\n\n如需短信验证：关闭 FMAA 时会打开验证窗口；FMAA 兜底模式不打开验证窗口，直接改用 FMAA。\n\n继续吗？",
            times.len(),
            times.join("、")
        );
        if !self.ask_yes_no("安装系统计划任务", &text) {
            return;
        }
        match task_scheduler::install_times(&self.root, &times) {
            Ok(_) => {
                self.settings.scheduled_tasks = times;
                let _ = preferences::save_settings(&self.root, &self.settings);
                self.show_toast("已安装系统计划任务", Level::Ok);
                if self.settings.autostart
                    && self.ask_yes_no(
                        "关闭开机自启？",
                        "计划任务已安装，程序无需常驻自启。要关闭开机自启吗？",
                    )
                {
                    self.set_autostart = false;
                    if autostart::set_enabled(false).is_ok() {
                        self.save_preferences();
                    }
                }
                self.invalidate();
            }
            Err(e) => {
                self.error_box("安装计划任务失败", &e);
            }
        }
    }

    fn remove_scheduled_tasks(&mut self) {
        if !self.ask_yes_no(
            "移除计划任务",
            "确定移除本目录创建的系统计划任务吗？\n移除后，关闭本程序时不会自动签到。",
        ) {
            return;
        }
        match task_scheduler::remove(&self.root) {
            Ok(removed) => {
                self.settings.scheduled_tasks.clear();
                let _ = preferences::save_settings(&self.root, &self.settings);
                if removed.is_empty() {
                    self.show_toast("没有找到系统计划任务，已清除本地记录", Level::Ok);
                } else {
                    self.show_toast("已移除系统计划任务", Level::Ok);
                }
                self.invalidate();
            }
            Err(e) => {
                self.error_box("移除计划任务失败", &e);
            }
        }
    }

    fn check_updates(&mut self) {
        if self.update_busy {
            return;
        }
        self.update_busy = true;
        self.update_progress = 0.0;
        self.update_state = "正在检查上游版本…".into();
        self.update_detail = "只读取版本信息，不会修改项目文件。".into();
        let tx = self.tx.clone();
        let root = self.root.clone();
        thread::spawn(move || {
            let result = updater::check_for_updates(&root, 15.0, None).map_err(|e| e.0);
            let _ = tx.send(Msg::UpdateCheckDone(result));
        });
        self.invalidate();
    }

    fn render_update_info(&mut self, info: UpdateInfo) {
        let has = info.has_update;
        if has {
            self.update_state = format!("发现上游更新 · v{}", info.remote_version);
            self.apply_enabled = true;
        } else {
            self.update_state = format!("已是最新 · v{}", info.remote_version);
            self.apply_enabled = false;
        }
        self.update_progress = 1.0;
        let mut detail = format!("项目版本：{}　分支：{}", info.local_version, info.branch);
        detail.push_str(&format!("\n本地提交：{}", short_sha(&info.local_sha)));
        detail.push_str(&format!(
            "\n源码状态：{}",
            if info.source_match {
                "与本地提交一致".to_string()
            } else {
                format!("有 {} 个文件差异", info.changed_files)
            }
        ));
        detail.push_str(&format!("\n上游提交：{}", short_sha(&info.remote_sha)));
        detail.push_str(&format!("\n检查时间：{}", info.checked_at));
        if !info.message.trim().is_empty() {
            detail.push('\n');
            detail.push_str(info.message.trim());
        }
        self.update_detail = detail;
        self.last_update = Some(info);
    }

    fn apply_updates(&mut self) {
        let Some(info) = self.last_update.clone() else {
            return;
        };
        if !info.has_update {
            self.info_box("已是最新", "当前代码已与上游一致，无需更新。");
            return;
        }
        let sha = info.remote_sha.clone();
        let confirm = format!(
            "更新只写入 fzu-auto-checkin-main，不会改动 local-src 中的本地覆盖层；config.yaml、桌面程序、Python 运行环境、数据和备份都会保留。\n\n目标提交：{}",
            short_sha(&sha)
        );
        if !self.ask_yes_no("确认更新", &confirm) {
            return;
        }
        self.update_busy = true;
        self.apply_enabled = false;
        self.update_progress = 0.1;
        self.update_state = "正在下载上游源码…".into();
        let tx = self.tx.clone();
        let root = self.root.clone();
        thread::spawn(move || {
            let result = (|| -> Result<UpdateResult, String> {
                let backups = root.join("backups");
                fs::create_dir_all(&backups).map_err(|e| e.to_string())?;
                let archive = backups.join("upstream.zip");
                updater::download_archive(&sha, &archive, 60.0).map_err(|e| e.0)?;
                let result = updater::apply_update(&root, &archive, &sha, None).map_err(|e| e.0);
                let _ = fs::remove_file(&archive);
                result
            })();
            let _ = tx.send(Msg::UpdateApplyDone(result));
        });
        self.invalidate();
    }

    // ------------------------------------------------------------------ 自绘下拉选择
    fn open_dropdown(
        &mut self,
        kind: DropdownKind,
        picker: Action,
        labels: &[&str],
        keys: &[&str],
        current: Option<&str>,
    ) {
        if labels.is_empty() {
            return;
        }
        let current_idx = current
            .and_then(|c| keys.iter().position(|k| *k == c))
            .or_else(|| current.and_then(|c| labels.iter().position(|l| *l == c)));
        let anchor = self
            .combo_anchors
            .iter()
            .rev()
            .find(|(a, _)| *a == picker)
            .map(|(_, r)| *r)
            .unwrap_or(Rect::new(0, 0, 0, 0));
        self.dropdown = Some(DropdownMenu {
            kind,
            items: labels.iter().map(|s| s.to_string()).collect(),
            keys: keys.iter().map(|s| s.to_string()).collect(),
            current: current_idx,
            anchor,
        });
        self.invalidate();
    }

    fn close_dropdown(&mut self) {
        if self.dropdown.take().is_some() {
            self.invalidate();
        }
    }

    fn apply_dropdown_pick(&mut self, index: usize) {
        let Some(menu) = self.dropdown.take() else {
            return;
        };
        let Some(key) = menu.keys.get(index).cloned() else {
            return;
        };
        match menu.kind {
            DropdownKind::NotifyType => {
                if key != self.notify_type {
                    self.notify_type = key;
                    self.mark_form_dirty();
                }
            }
            DropdownKind::FmaaAddress => {
                if key != self.form.fmaa_address {
                    self.form.fmaa_address = key;
                    self.mark_form_dirty();
                }
            }
            DropdownKind::StartupPage => {
                if key != self.startup_page {
                    self.startup_page = key;
                    self.save_preferences();
                }
            }
            DropdownKind::QuitAfter => {
                if key != self.quit_after {
                    self.quit_after = key;
                    self.save_preferences();
                }
            }
        }
    }

    // ------------------------------------------------------------------ 点击与操作分发
    pub fn on_click(&mut self, x_px: i32, y_px: i32) {
        let x = (x_px as f64 / self.scale).round() as i32;
        let y = (y_px as f64 / self.scale).round() as i32;
        self.mouse = (x, y);
        if self.dropdown.is_some() {
            let inside = self
                .dropdown_rect
                .map(|r| r.contains(x, y))
                .unwrap_or(false);
            if inside {
                let action = self
                    .hits
                    .iter()
                    .rev()
                    .find(|h| h.rect.contains(x, y) && matches!(h.action, Action::DropdownPick(_)))
                    .map(|h| h.action);
                if let Some(action) = action {
                    self.dispatch(action);
                }
                self.invalidate();
                return;
            }
            // 点击下拉面板之外：关闭下拉，若点在原选择器上则重新展开；否则按常规控件命中处理。
            let open_kind = self.dropdown.as_ref().map(|m| m.kind);
            let on_picker = self
                .combo_anchors
                .iter()
                .rev()
                .find(|(a, r)| r.contains(x, y) && matches!(a, Action::PickNotifyType | Action::PickFmaaAddress | Action::PickStartupPage | Action::PickQuitAfter))
                .map(|(a, _)| *a);
            self.dropdown = None;
            if let Some(action) = on_picker {
                let toggling = matches!(
                    (open_kind, action),
                    (Some(DropdownKind::NotifyType), Action::PickNotifyType)
                        | (Some(DropdownKind::FmaaAddress), Action::PickFmaaAddress)
                        | (Some(DropdownKind::StartupPage), Action::PickStartupPage)
                        | (Some(DropdownKind::QuitAfter), Action::PickQuitAfter)
                );
                if !toggling {
                    self.dispatch(action);
                }
                self.invalidate();
                return;
            }
        }
        let sms_mode = self.sms.is_some();
        let action = self
            .hits
            .iter()
            .rev()
            .find(|h| {
                if !h.rect.contains(x, y) {
                    return false;
                }
                if sms_mode {
                    matches!(
                        h.action,
                        Action::Focus(Field::SmsPhone)
                            | Action::Focus(Field::SmsCode)
                            | Action::SmsSend
                            | Action::SmsVerify
                            | Action::SmsCancel
                            | Action::ToggleSmsTrust
                    )
                } else {
                    true
                }
            })
            .map(|h| h.action.clone());
        let Some(action) = action else {
            if !sms_mode {
                self.commit_field_focus();
                self.focus = None;
            }
            self.invalidate();
            return;
        };
        self.shift_down = unsafe {
            let down = |vk: i32| {
                ((GetKeyState(vk) as u16) & 0x8000) != 0
                    || ((GetAsyncKeyState(vk) as u16) & 0x8000) != 0
            };
            down(0x10) || down(0xA0) || down(0xA1)
        };
        self.dbl_click = false;
        if let Action::Focus(field) = &action {
            let now = Instant::now();
            if let Some((t, lx, ly, lf)) = self.last_click {
                if lf == *field
                    && now.duration_since(t) < Duration::from_millis(450)
                    && (x - lx).abs() <= 4
                    && (y - ly).abs() <= 4
                {
                    self.dbl_click = true;
                }
            }
            self.last_click = Some((now, x, y, *field));
        }
        self.dispatch(action);
        self.invalidate();
    }

    pub fn on_mouse_up(&mut self, _x_px: i32, _y_px: i32) {
        self.grip_drag = None;
        self.mouse_selecting = false;
        self.log_selecting = false;
        self.log_hdrag = None;
    }

    pub fn on_mouse_move(&mut self, x_px: i32, y_px: i32) {
        let x = (x_px as f64 / self.scale).round() as i32;
        let y = (y_px as f64 / self.scale).round() as i32;
        self.mouse = (x, y);
        self.hover = Some((x, y));
        if self.log_hdrag.is_some() && self.page == Page::Logs {
            if let Some((start_x, start_scroll)) = self.log_hdrag {
                let tw = self.log_view.w.max(1);
                let thumb_w = ((tw as f64 * tw as f64) / self.log_max_w.max(1) as f64)
                    .max(24.0)
                    .min(tw as f64) as i32;
                let span = (tw - thumb_w).max(1);
                let max_x = self.log_max_x.max(0);
                let scroll = start_scroll as f64
                    + (x - start_x) as f64 * max_x as f64 / span as f64;
                self.log_scroll_x = (scroll.round() as i32).clamp(0, max_x);
                self.invalidate();
            }
            return;
        }
        if self.log_selecting && self.page == Page::Logs {
            if let Some(pos) = self.log_pos_at(x, y) {
                if self.log_sel_focus != Some(pos) {
                    self.log_sel_focus = Some(pos);
                    self.invalidate();
                }
            }
            return;
        }
        if self.mouse_selecting {
            if let Some(field) = self.focus {
                let idx = if field == Field::Raw {
                    self.raw_index_at(x, y)
                } else {
                    self.field_index_at(field, x)
                };
                if let Some(idx) = idx {
                    let len = self.field_len(field);
                    let idx = idx.min(len);
                    if idx != self.caret {
                        self.caret = idx;
                        if field == Field::Raw {
                            self.adjust_raw_scroll();
                        }
                        self.invalidate();
                    }
                }
                return;
            }
        }
        if let Some((start_y, start_lines)) = self.grip_drag {
            let delta = (y - start_y) / 18;
            let next = (start_lines + delta).clamp(5, 30);
            if next != self.raw_lines {
                self.raw_lines = next;
                self.invalidate();
            }
        }
        if self.dropdown.is_some() {
            self.invalidate();
        }
    }

    pub fn on_wheel(&mut self, delta: i32, x_px: i32, y_px: i32) {
        if delta == 0 {
            return;
        }
        let shift = unsafe {
            let down = |vk: i32| {
                ((GetKeyState(vk) as u16) & 0x8000) != 0
                    || ((GetAsyncKeyState(vk) as u16) & 0x8000) != 0
            };
            down(0x10) || down(0xA0) || down(0xA1)
        };
        let step: i32 = if delta > 0 { -48 } else { 48 };
        if self.page == Page::Config && self.sms.is_none() {
            let mx = (x_px as f64 / self.scale).round() as i32;
            let my = (y_px as f64 / self.scale).round() as i32;
            let over_editor = self.raw_view.w > 0 && self.raw_view.contains(mx, my);
            if over_editor {
                let line_h = pt_px(self.raw_font_size) + 5;
                let eh = self.raw_lines * line_h + 12;
                let visible = ((eh - 8) / line_h).max(1);
                let total = self.raw_text.split('\n').count() as i32;
                let dy = if step > 0 { 3 } else { -3 };
                self.raw_scroll = (self.raw_scroll + dy).clamp(0, (total - visible).max(0));
                self.invalidate();
                return;
            }
        }
        if self.page == Page::Logs && self.sms.is_none() {
            if shift {
                // Shift + 滚轮横向滚动日志
                self.log_scroll_x = (self.log_scroll_x - delta.signum() * 48)
                    .clamp(0, self.log_max_x.max(0));
                self.invalidate();
                return;
            }
            let lines_per_view = (self.log_view.h / 18).max(1);
            let total = self.logs.len() as i32;
            let max_back = (total - lines_per_view).max(0);
            // 滚轮向上（delta > 0）查看更早的日志：log_scroll_back 增大
            let dy = if delta > 0 { 3 } else { -3 };
            self.log_scroll_back = (self.log_scroll_back + dy).clamp(0, max_back);
            self.invalidate();
            return;
        }
        let idx = self.page.index();
        let max = self.scroll_max[idx].max(0);
        self.scroll[idx] = (self.scroll[idx] + step).clamp(0, max);
        self.invalidate();
    }

    /// 横向滚轮（WM_MOUSEHWHEEL）：日志页左右滚动。
    pub fn on_hwheel(&mut self, delta: i32) {
        if delta == 0 || self.page != Page::Logs || self.sms.is_some() {
            return;
        }
        self.log_scroll_x = (self.log_scroll_x + delta.signum() * 48)
            .clamp(0, self.log_max_x.max(0));
        self.invalidate();
    }

    fn commit_field_focus(&mut self) {
        if self.focus == Some(Field::Opacity) {
            self.save_preferences();
        }
        self.sel_anchor = None;
        self.mouse_selecting = false;
        self.field_scroll = 0;
    }

    fn dispatch(&mut self, action: Action) {
        match action {
            Action::Nav(page) => {
                self.commit_field_focus();
                self.show_page(page);
            }
            Action::Theme => self.toggle_theme(),
            Action::CheckinNow | Action::StartNow => {
                self.start_run(true, false, false, false);
            }
            Action::StartPlanned => {
                self.start_run(false, false, false, false);
            }
            Action::StopRun => self.stop_run(),
            Action::ClearLog => self.clear_logs(),
            Action::FocusLogs => {
                self.commit_field_focus();
                self.focus = None;
                if let Some(pos) = self.log_pos_at(self.mouse.0, self.mouse.1) {
                    self.log_sel_anchor = Some(pos);
                    self.log_sel_focus = Some(pos);
                    self.log_selecting = true;
                }
                self.invalidate();
            }
            Action::LogHGrip => {
                self.log_hdrag = Some((self.mouse.0, self.log_scroll_x));
            }
            Action::CopyLogs => self.copy_logs_selection_or_all(),
            Action::SaveConfig | Action::FmaaSave => {
                self.commit_field_focus();
                self.save_active_config();
            }
            Action::ReloadConfig => self.reload_from_disk(),
            Action::RestoreBackup => self.restore_previous_config(),
            Action::FetchToken => self.start_token_refresh(),
            Action::OpenUrl("amap") => self.open_amap_picker(),
            Action::OpenUrl(key) => self.open_config_url(key),
            Action::FetchCalendar => self.start_calendar_fetch(),
            Action::ToggleVacationEnabled => {
                self.vacation_enabled = !self.vacation_enabled;
                self.mark_form_dirty();
            }
            Action::ToggleVacationNotify => {
                if self.vacation_enabled {
                    self.vacation_notify = !self.vacation_notify;
                    self.mark_form_dirty();
                }
            }
            Action::ToggleNotifyEnabled => {
                self.notify_enabled = !self.notify_enabled;
                self.mark_form_dirty();
            }
            Action::PickNotifyType => {
                if !self.notify_enabled {
                    return;
                }
                let items = ["Server酱", "Windows 系统", "不推送"];
                let keys = ["serverchan", "windows", "none"];
                let current = self.notify_type.clone();
                self.open_dropdown(
                    DropdownKind::NotifyType,
                    Action::PickNotifyType,
                    &items,
                    &keys,
                    Some(&current),
                );
            }
            Action::SelectTime(i) => {
                self.selected_time = if self.selected_time == Some(i) {
                    None
                } else {
                    Some(i)
                };
            }
            Action::PickTime(field) => self.open_time_picker(field),
            Action::PickTimeHour(hour) => {
                if let Some(Picker::Time { hour: h, .. }) = &mut self.picker {
                    *h = hour;
                }
            }
            Action::PickTimeMinute(minute) => {
                let pair = if let Some(Picker::Time { hour, minute: m, .. }) = &mut self.picker {
                    *m = minute;
                    Some((*hour, *m))
                } else {
                    None
                };
                if let Some((h, m)) = pair {
                    self.confirm_time(h, m);
                }
            }
            Action::PickDate(row, col) => self.open_date_picker(row, col),
            Action::DateShift(offset) => self.shift_date_month(offset),
            Action::DateChoose(day) => self.choose_date(day),
            Action::HolidayToggle(i) => self.toggle_holiday(i),
            Action::HolidayAdd => self.add_selected_holidays(),
            Action::HolidayCancel => self.picker = None,
            Action::HolidayOpenSource => {
                let url = match &self.picker {
                    Some(Picker::Holiday { source_url, .. }) => source_url.clone(),
                    _ => String::new(),
                };
                if !url.is_empty() {
                    let _ = self.open_url(&url);
                }
            }
            Action::RemoveScheduleTime => self.remove_schedule_time(),
            Action::AddLocationRow => {
                self.form.locs.push(LocRow::default());
                self.update_locs_enabled();
                self.mark_form_dirty();
            }
            Action::RemoveLocationRow(i) => {
                if i < self.form.locs.len() {
                    self.form.locs.remove(i);
                    self.update_locs_enabled();
                    self.mark_form_dirty();
                }
            }
            Action::AddVacationRow => {
                if self.vacation_enabled {
                    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
                    self.form.vacs.push(VacRow {
                        name: String::new(),
                        start: today.clone(),
                        end: today,
                    });
                    self.mark_form_dirty();
                }
            }
            Action::RemoveVacationRow(i) => {
                if i < self.form.vacs.len() && self.vacation_enabled {
                    self.form.vacs.remove(i);
                    if let Some(Picker::Date { row, .. }) = &mut self.picker {
                        if *row == i {
                            self.picker = None;
                        } else if *row > i {
                            *row -= 1;
                        }
                    }
                    self.mark_form_dirty();
                }
            }
            Action::ToggleReveal => self.toggle_reveal(),
            Action::ZoomRaw(d) => self.zoom_raw(d),
            Action::Focus(field) => {
                if self.field_enabled(field) {
                    let already = self.focus == Some(field);
                    let old_caret = self.caret;
                    if !already {
                        self.commit_field_focus();
                        self.focus = Some(field);
                        self.field_scroll = 0;
                        self.sel_anchor = None;
                    }
                    let len = self.field_len(field);
                    let idx = if field == Field::Raw {
                        self.raw_index_at(self.mouse.0, self.mouse.1)
                            .unwrap_or(len)
                    } else {
                        self.field_index_at(field, self.mouse.0).unwrap_or(len)
                    }
                    .min(len);
                    if self.dbl_click {
                        self.caret = idx;
                        self.select_word(field);
                        self.mouse_selecting = false;
                    } else if self.shift_down && already {
                        if self.sel_anchor.is_none() {
                            self.sel_anchor = Some(old_caret.min(len));
                        }
                        self.caret = idx;
                        self.mouse_selecting = true;
                    } else {
                        self.caret = idx;
                        self.sel_anchor = Some(idx);
                        self.mouse_selecting = true;
                    }
                    if field == Field::Raw {
                        self.adjust_raw_scroll();
                    }
                }
            }
            Action::RawGrip => {
                self.grip_drag = Some((self.mouse.1, self.raw_lines));
            }
            Action::FmaaMode(m) => {
                if self.fmaa_mode != m {
                    self.fmaa_mode = m.to_string();
                    self.mark_form_dirty();
                }
            }
            Action::FmaaLogin(l) => {
                if self.fmaa_login != l {
                    self.fmaa_login = l.to_string();
                    self.mark_form_dirty();
                }
            }
            Action::ToggleAutoDetect => {
                self.fmaa_auto_detect = !self.fmaa_auto_detect;
                if self.fmaa_auto_detect && !self.fmaa_detect_pending {
                    self.start_fmaa_detect();
                }
                self.mark_form_dirty();
            }
            Action::ToggleLaunchOnFailure => {
                self.fmaa_launch_on_failure = !self.fmaa_launch_on_failure;
                self.mark_form_dirty();
            }
            Action::ToggleRestartServer => {
                self.fmaa_restart_server = !self.fmaa_restart_server;
                self.mark_form_dirty();
            }
            Action::ToggleRestartProcess => {
                self.fmaa_restart_process = !self.fmaa_restart_process;
                self.mark_form_dirty();
            }
            Action::ToggleFmaaMinimize => {
                self.fmaa_minimize = !self.fmaa_minimize;
                self.mark_form_dirty();
            }
            Action::ToggleFmaaShutdown => {
                self.fmaa_shutdown = !self.fmaa_shutdown;
                self.mark_form_dirty();
            }
            Action::PickFmaaAddress => {
                if self.fmaa_auto_detect {
                    return;
                }
                let mut items: Vec<String> = self.fmaa_addresses.clone();
                let cur = self.form.fmaa_address.trim().to_string();
                if !cur.is_empty() && !items.contains(&cur) {
                    items.insert(0, cur.clone());
                }
                if items.is_empty() {
                    self.info_box("没有可选地址", "未检测到 MuMu 实例地址，可直接在输入框中填写。");
                    return;
                }
                let labels: Vec<&str> = items.iter().map(String::as_str).collect();
                let keys: Vec<&str> = items.iter().map(String::as_str).collect();
                let current = (!cur.is_empty()).then_some(cur.as_str());
                self.open_dropdown(
                    DropdownKind::FmaaAddress,
                    Action::PickFmaaAddress,
                    &labels,
                    &keys,
                    current,
                );
            }
            Action::FmaaBrowseAdb => self.choose_fmaa_adb(),
            Action::FmaaBrowseMumu => self.choose_fmaa_mumu(),
            Action::FmaaTest => self.test_fmaa_connection(),
            Action::FmaaPreview => {
                if self.start_run(false, false, false, true) {
                    self.show_page(Page::Logs);
                }
            }
            Action::OpenProject => {
                self.open_url(REPO_URL);
            }
            Action::CopyRepo => {
                self.clipboard_set(REPO_URL);
                self.set_status("已复制到剪贴板");
                self.show_toast("已复制到剪贴板", Level::Ok);
            }
            Action::InstallTasks => self.install_scheduled_tasks(),
            Action::RemoveTasks => self.remove_scheduled_tasks(),
            Action::ToggleSetting(key) => self.toggle_setting(key),
            Action::ToggleAutostart => self.toggle_autostart(),
            Action::PickStartupPage => {
                let labels = ["概览", "配置", "FMAA", "运行日志", "关于"];
                let keys = ["overview", "config", "fmaa", "logs", "about"];
                let current = self.startup_page.clone();
                self.open_dropdown(
                    DropdownKind::StartupPage,
                    Action::PickStartupPage,
                    &labels,
                    &keys,
                    Some(&current),
                );
            }
            Action::PickQuitAfter => {
                let labels = ["不自动退出", "仅自动签到后", "每次签到后"];
                let keys = ["never", "auto", "always"];
                let current = self.quit_after.clone();
                self.open_dropdown(
                    DropdownKind::QuitAfter,
                    Action::PickQuitAfter,
                    &labels,
                    &keys,
                    Some(&current),
                );
            }
            Action::DropdownPick(i) => self.apply_dropdown_pick(i),
            Action::SetTheme(dark) => {
                if self.dark != dark {
                    self.dark = dark;
                    self.save_preferences();
                    super::apply_title_bar_theme(self.hwnd, self.dark);
                }
            }
            Action::CheckUpdates => self.check_updates(),
            Action::ApplyUpdates => self.apply_updates(),
            Action::SmsSend => self.sms_send(),
            Action::SmsVerify => self.sms_verify(),
            Action::SmsCancel => self.sms_cancel(),
            Action::ToggleSmsTrust => {
                if let Some(sms) = &mut self.sms {
                    sms.trust = !sms.trust;
                }
                self.invalidate();
            }
        }
    }

    pub fn field_enabled(&self, field: Field) -> bool {
        match field {
            Field::FmaaAddress => !self.fmaa_auto_detect,
            Field::Longitude | Field::Latitude | Field::ActualLocation => self.locs_enabled,
            Field::Vac(..) => self.vacation_enabled,
            Field::NotifyKey => {
                self.notify_enabled && self.notify_type == "serverchan"
            }
            Field::SmsPhone | Field::SmsCode => self.sms.is_some(),
            Field::Opacity => true,
            _ => true,
        }
    }

    pub fn field_text(&self, field: Field) -> Option<&str> {
        if field == Field::Raw {
            Some(&self.raw_text)
        } else {
            self.form.field(field).map(String::as_str)
        }
    }

    // ------------------------------------------------------------------ 编辑辅助
    fn field_len(&self, field: Field) -> usize {
        self.field_text(field)
            .map(|t| t.chars().count())
            .unwrap_or(0)
    }

    pub(super) fn selection_range(&self, field: Field) -> Option<(usize, usize)> {
        if self.focus != Some(field) {
            return None;
        }
        let anchor = self.sel_anchor?;
        let len = self.field_len(field);
        let a = anchor.min(len);
        let b = self.caret.min(len);
        if a == b {
            None
        } else {
            Some((a.min(b), a.max(b)))
        }
    }

    fn selected_text(&self, field: Field) -> Option<String> {
        let (a, b) = self.selection_range(field)?;
        let text = self.field_text(field)?;
        let chars: Vec<char> = text.chars().collect();
        Some(chars[a..b].iter().collect())
    }

    fn delete_selection(&mut self, field: Field) -> bool {
        let Some((a, b)) = self.selection_range(field) else {
            return false;
        };
        if let Some(text) = self.text_mut(field) {
            let ba = char_to_byte(text, a);
            let bb = char_to_byte(text, b);
            text.replace_range(ba..bb, "");
        }
        self.caret = a;
        self.sel_anchor = None;
        true
    }

    fn select_word(&mut self, field: Field) {
        let Some(text) = self.field_text(field) else {
            return;
        };
        let chars: Vec<char> = text.chars().collect();
        if chars.is_empty() {
            self.sel_anchor = Some(0);
            self.caret = 0;
            return;
        }
        let is_word = |c: char| c.is_alphanumeric() || "_-./@:".contains(c);
        let mut pos = self.caret.min(chars.len());
        if pos >= chars.len() || !is_word(chars[pos]) {
            if pos > 0 && is_word(chars[pos - 1]) {
                pos -= 1;
            }
        }
        if pos < chars.len() && is_word(chars[pos]) {
            let mut a = pos;
            while a > 0 && is_word(chars[a - 1]) {
                a -= 1;
            }
            let mut b = pos + 1;
            while b < chars.len() && is_word(chars[b]) {
                b += 1;
            }
            self.sel_anchor = Some(a);
            self.caret = b;
        } else {
            self.sel_anchor = Some(0);
            self.caret = chars.len();
        }
    }

    fn field_index_at(&self, field: Field, mouse_x: i32) -> Option<usize> {
        let (_, rect, offsets) = self
            .field_metrics
            .iter()
            .find(|(f, _, _)| *f == field)?;
        let scroll = if self.focus == Some(field) {
            self.field_scroll
        } else {
            0
        };
        let local = mouse_x - (rect.x + 6) + scroll;
        Some(nearest_offset(offsets, local))
    }

    fn raw_index_at(&self, mouse_x: i32, mouse_y: i32) -> Option<usize> {
        let m = self.raw_metrics.as_ref()?;
        if m.lines.is_empty() {
            return Some(0);
        }
        let rel_y = mouse_y - (m.rect.y + 4);
        let row = (rel_y / m.line_h.max(1)).max(0);
        let line_idx = ((m.scroll + row).max(0) as usize).min(m.lines.len() - 1);
        let (start, offsets) = &m.lines[line_idx];
        let local = mouse_x - (m.rect.x + 6);
        Some(*start + nearest_offset(offsets, local))
    }

    fn move_caret_to(&mut self, field: Field, target: usize, shift: bool) {
        let len = self.field_len(field);
        let old = self.caret.min(len);
        let target = target.min(len);
        if shift {
            if self.sel_anchor.is_none() {
                self.sel_anchor = Some(old);
            }
            self.caret = target;
        } else {
            self.sel_anchor = None;
            self.caret = target;
        }
        if field == Field::Raw {
            self.adjust_raw_scroll();
        }
    }

    // ------------------------------------------------------------------ 键盘 / 字符输入
    pub fn on_char(&mut self, code: u32) {
        let Some(focus) = self.focus else {
            return;
        };
        if self.sms.is_some() && !matches!(focus, Field::SmsPhone | Field::SmsCode) {
            return;
        }
        if !self.field_enabled(focus) {
            return;
        }
        if code == 13 && focus == Field::Raw {
            self.insert_char(focus, '\n');
            return;
        }
        if code == 9 && focus == Field::Raw {
            self.insert_char(focus, ' ');
            return;
        }
        if code < 32 {
            return;
        }
        if let Some(ch) = char::from_u32(code) {
            self.insert_char(focus, ch);
        }
    }

    fn insert_char(&mut self, field: Field, ch: char) {
        if matches!(field, Field::SmsPhone | Field::SmsCode) && !ch.is_ascii_digit() {
            return;
        }
        // 选区存在时先删除选区，再按删除后的长度校验上限。
        let sel = self.selection_range(field);
        let after_len = self
            .field_len(field)
            .saturating_sub(sel.map(|(a, b)| b - a).unwrap_or(0));
        if field == Field::SmsPhone && after_len >= 11 {
            return;
        }
        if field == Field::SmsCode && after_len >= 6 {
            return;
        }
        if sel.is_some() {
            self.delete_selection(field);
        }
        let raw_mode = field == Field::Raw;
        let caret = self.caret;
        let idx = {
            let Some(text) = self.text_mut(field) else {
                return;
            };
            let char_len = text.chars().count();
            let idx = caret.min(char_len);
            let byte_idx = char_to_byte(text, idx);
            text.insert(byte_idx, ch);
            idx
        };
        self.caret = idx + 1;
        self.sel_anchor = None;
        if raw_mode {
            self.mark_raw_dirty();
        } else if matches!(field, Field::SmsPhone) {
            self.sms_phone_edited();
        } else if !matches!(field, Field::Opacity | Field::SmsCode) {
            self.mark_form_dirty();
        }
        if matches!(field, Field::Loc(..)) {
            self.update_locs_enabled();
        }
        if raw_mode {
            self.adjust_raw_scroll();
        }
        self.invalidate();
    }

    fn text_mut(&mut self, field: Field) -> Option<&mut String> {
        if field == Field::Raw {
            Some(&mut self.raw_text)
        } else {
            self.form.field_mut(field)
        }
    }

    pub fn on_key(&mut self, vk: u32, ctrl: bool, shift: bool) {
        if vk == 0x1B && self.dropdown.is_some() {
            self.close_dropdown();
            self.invalidate();
            return;
        }
        if ctrl && vk == 0x53 {
            self.commit_field_focus();
            self.save_active_config();
            self.invalidate();
            return;
        }
        if ctrl && vk == 0x52 {
            self.start_run(true, false, false, false);
            self.invalidate();
            return;
        }
        if self.page == Page::Logs && self.sms.is_none() {
            if ctrl && vk == 0x41 {
                // 全选日志
                if let Some(last) = self.logs.len().checked_sub(1) {
                    let len = log_line_display(&self.logs[last]).chars().count();
                    self.log_sel_anchor = Some(LogPos { line: 0, col: 0 });
                    self.log_sel_focus = Some(LogPos { line: last, col: len });
                    self.log_selecting = false;
                    self.invalidate();
                }
                return;
            }
            if ctrl && vk == 0x43 {
                // 复制选中的日志（没有选区时复制全部）
                self.copy_logs_selection_or_all();
                return;
            }
            if vk == 0x1B {
                self.log_sel_anchor = None;
                self.log_sel_focus = None;
                self.log_selecting = false;
                self.invalidate();
                return;
            }
        }
        let Some(focus) = self.focus else {
            return;
        };
        if self.sms.is_some() && !matches!(focus, Field::SmsPhone | Field::SmsCode) {
            return;
        }
        if !self.field_enabled(focus) {
            return;
        }
        let raw_mode = focus == Field::Raw;
        if ctrl && vk == 0x41 {
            // Ctrl+A 全选
            let len = self.field_len(focus);
            self.sel_anchor = Some(0);
            self.caret = len;
            self.invalidate();
            return;
        }
        if ctrl && vk == 0x43 {
            // Ctrl+C 复制选区
            if let Some(text) = self.selected_text(focus) {
                self.clipboard_set(&text);
            }
            return;
        }
        if ctrl && vk == 0x58 {
            // Ctrl+X 剪切选区
            if let Some(text) = self.selected_text(focus) {
                self.clipboard_set(&text);
                if self.delete_selection(focus) {
                    self.after_edit(focus);
                }
            }
            return;
        }
        if ctrl && vk == 0x56 {
            // Ctrl+V 粘贴（替换选区）
            if let Some(text) = self.clipboard_get() {
                let cleaned: String = if raw_mode {
                    text.replace("\r\n", "\n").replace('\r', "\n")
                } else {
                    text.replace(['\r', '\n'], " ")
                };
                if self.delete_selection(focus) {
                    self.after_edit(focus);
                }
                for ch in cleaned.chars() {
                    if ch >= ' ' || (raw_mode && ch == '\n') {
                        self.insert_char(focus, ch);
                    }
                }
            }
            return;
        }
        match vk {
            0x08 => {
                // 退格：有选区先删选区，否则删除光标前一个字符
                if self.delete_selection(focus) {
                    self.after_edit(focus);
                } else {
                    let len = self.field_len(focus);
                    if self.caret > 0 && len > 0 {
                        let idx = self.caret.min(len) - 1;
                        if let Some(text) = self.text_mut(focus) {
                            let b = char_to_byte(text, idx);
                            text.remove(b);
                        }
                        self.caret = idx;
                        self.after_edit(focus);
                    }
                }
            }
            0x2E => {
                // Delete：有选区先删选区，否则删除光标后一个字符
                if self.delete_selection(focus) {
                    self.after_edit(focus);
                } else {
                    let len = self.field_len(focus);
                    if self.caret < len {
                        let caret_i = self.caret;
                        if let Some(text) = self.text_mut(focus) {
                            let b = char_to_byte(text, caret_i);
                            text.remove(b);
                        }
                        self.after_edit(focus);
                    }
                }
            }
            0x25 => {
                // ←
                let sel = self.selection_range(focus);
                if !shift {
                    if let Some((a, _)) = sel {
                        self.move_caret_to(focus, a, false);
                    } else {
                        self.move_caret_to(focus, self.caret.saturating_sub(1), false);
                    }
                } else {
                    self.move_caret_to(focus, self.caret.saturating_sub(1), true);
                }
            }
            0x27 => {
                // →
                let sel = self.selection_range(focus);
                let len = self.field_len(focus);
                if !shift {
                    if let Some((_, b)) = sel {
                        self.move_caret_to(focus, b, false);
                    } else {
                        self.move_caret_to(focus, self.caret.saturating_add(1).min(len), false);
                    }
                } else {
                    self.move_caret_to(focus, self.caret.saturating_add(1).min(len), true);
                }
            }
            0x24 => {
                // Home
                let target = if raw_mode {
                    let before: String = self.raw_text.chars().take(self.caret).collect();
                    before
                        .rfind('\n')
                        .map(|i| before[..i].chars().count() + 1)
                        .unwrap_or(0)
                } else {
                    0
                };
                self.move_caret_to(focus, target, shift);
            }
            0x23 => {
                // End
                let target = if raw_mode {
                    let chars: Vec<char> = self.raw_text.chars().collect();
                    let mut idx = self.caret.min(chars.len());
                    while idx < chars.len() && chars[idx] != '\n' {
                        idx += 1;
                    }
                    idx
                } else {
                    self.field_len(focus)
                };
                self.move_caret_to(focus, target, shift);
            }
            0x26 if raw_mode => {
                // ↑：保持列号移到上一行
                let before: String = self.raw_text.chars().take(self.caret).collect();
                let line_start = before
                    .rfind('\n')
                    .map(|i| before[..i].chars().count() + 1)
                    .unwrap_or(0);
                let col = self.caret - line_start;
                if line_start > 0 {
                    let prev_end = line_start - 1;
                    let prev_text: String = self.raw_text.chars().take(prev_end).collect();
                    let prev_start = prev_text
                        .rfind('\n')
                        .map(|i| prev_text[..i].chars().count() + 1)
                        .unwrap_or(0);
                    let prev_len = prev_end - prev_start;
                    self.move_caret_to(focus, prev_start + col.min(prev_len), shift);
                }
            }
            0x28 if raw_mode => {
                // ↓：保持列号移到下一行
                let chars: Vec<char> = self.raw_text.chars().collect();
                let before: String = chars.iter().take(self.caret).collect();
                let line_start = before
                    .rfind('\n')
                    .map(|i| before[..i].chars().count() + 1)
                    .unwrap_or(0);
                let col = self.caret - line_start;
                let mut line_end = self.caret.min(chars.len());
                while line_end < chars.len() && chars[line_end] != '\n' {
                    line_end += 1;
                }
                if line_end < chars.len() {
                    let next_start = line_end + 1;
                    let mut next_end = next_start;
                    while next_end < chars.len() && chars[next_end] != '\n' {
                        next_end += 1;
                    }
                    let next_len = next_end - next_start;
                    self.move_caret_to(focus, next_start + col.min(next_len), shift);
                }
            }
            0x0D => {
                if focus == Field::SmsCode {
                    self.sms_verify();
                } else if raw_mode {
                    self.insert_char(focus, '\n');
                } else {
                    self.commit_field_focus();
                    self.focus = None;
                }
            }
            0x09 => {
                let order = self.tab_order();
                if !order.is_empty() {
                    let pos = order.iter().position(|f| *f == focus);
                    let mut idx = pos.map(|i| (i + 1) % order.len()).unwrap_or(0);
                    let mut attempts = 0;
                    while !self.field_enabled(order[idx]) && attempts < order.len() {
                        idx = (idx + 1) % order.len();
                        attempts += 1;
                    }
                    let next = order[idx];
                    if self.field_enabled(next) {
                        self.commit_field_focus();
                        self.focus = Some(next);
                        self.caret = self.field_len(next);
                        self.sel_anchor = None;
                        self.field_scroll = 0;
                    }
                }
            }
            0x1B => {
                self.commit_field_focus();
                self.focus = None;
            }
            _ => {}
        }
    }

    fn after_edit(&mut self, field: Field) {
        if field == Field::SmsPhone {
            // 修改手机号后旧验证码不能再用于校验，必须重新发送。
            self.sms_phone_edited();
        } else if field == Field::SmsCode {
            if let Some(sms) = &mut self.sms {
                if sms.error {
                    sms.error = false;
                    if sms.status.contains("验证码") && !sms.status.contains("正在") {
                        sms.status.clear();
                    }
                }
            }
        } else if field == Field::Raw {
            self.mark_raw_dirty();
            self.adjust_raw_scroll();
        } else if field != Field::Opacity {
            self.mark_form_dirty();
        }
        if matches!(field, Field::Loc(..)) {
            self.update_locs_enabled();
        }
        self.invalidate();
    }

    fn tab_order(&self) -> Vec<Field> {
        match self.page {
            Page::Config => {
                let mut order = vec![
                    Field::Token,
                    Field::Username,
                    Field::Password,
                    Field::Phone,
                    Field::Longitude,
                    Field::Latitude,
                    Field::ActualLocation,
                    Field::JitterM,
                    Field::TimeJitter,
                    Field::MaxWait,
                    Field::Tolerance,
                ];
                for i in 0..self.form.locs.len() {
                    order.push(Field::Loc(i, LocCol::Long));
                    order.push(Field::Loc(i, LocCol::Lat));
                    order.push(Field::Loc(i, LocCol::Weight));
                    order.push(Field::Loc(i, LocCol::Place));
                }
                for i in 0..self.form.vacs.len() {
                    order.push(Field::Vac(i, VacCol::Name));
                }
                order.push(Field::NotifyKey);
                order.push(Field::Raw);
                order
            }
            Page::Fmaa => vec![
                Field::FmaaAddress,
                Field::FmaaInstance,
                Field::FmaaAdb,
                Field::FmaaMumu,
            ],
            Page::About => vec![Field::Opacity],
            _ => Vec::new(),
        }
    }

    fn adjust_raw_scroll(&mut self) {
        if self.focus != Some(Field::Raw) {
            return;
        }
        let before: String = self.raw_text.chars().take(self.caret).collect();
        let line = before.matches('\n').count() as i32;
        let visible = self.raw_lines.max(1);
        if line < self.raw_scroll {
            self.raw_scroll = line;
        } else if line >= self.raw_scroll + visible {
            self.raw_scroll = line - visible + 1;
        }
    }

    // ------------------------------------------------------------------ 关闭
    pub fn on_close_request(&mut self) -> CloseAction {
        if self.exiting {
            return CloseAction::Destroy;
        }
        if self.settings.minimize_to_tray && self.tray_available {
            if self.settings.tray_notifications && !self.hwnd.is_null() {
                super::tray_notify(
                    self.hwnd,
                    "福大晚点名",
                    "程序仍在后台运行，自动签到继续；单击托盘图标可打开窗口。",
                    false,
                );
            }
            return CloseAction::Hide;
        }
        self.exit_application()
    }

    fn exit_application(&mut self) -> CloseAction {
        if self.update_busy {
            self.info_box(
                "更新进行中",
                "请等待更新完成或失败后再退出，避免文件只更新到一半。",
            );
            return CloseAction::Ignore;
        }
        if self.is_dirty() {
            let t = wide("未保存的修改");
            let x = wide("退出前保存配置吗？\n是：保存并退出；否：放弃修改；取消：继续编辑。");
            let choice = unsafe {
                MessageBoxW(
                    self.hwnd,
                    x.as_ptr(),
                    t.as_ptr(),
                    MB_YESNOCANCEL | MB_ICONQUESTION,
                )
            };
            if choice == IDCANCEL {
                return CloseAction::Ignore;
            }
            if choice == IDYES && !self.save_active_config() {
                return CloseAction::Ignore;
            }
        } else if self.settings.confirm_exit {
            if !self.ask_yes_no("退出程序", "确定退出福大晚点名吗？") {
                return CloseAction::Ignore;
            }
        }
        if self.run_running {
            if !self.ask_yes_no("任务仍在运行", "签到任务仍在运行，确定退出并停止它吗？") {
                return CloseAction::Ignore;
            }
            self.stop_run();
        }
        self.exiting = true;
        CloseAction::Destroy
    }

    pub fn on_destroy(&mut self) {
        if let Some(tx) = self.sms_cmd_tx.take() {
            let _ = tx.send(SmsCmd::Cancel);
        }
        if let Some(engine) = self.engine.take() {
            if let Ok(mut child) = engine.lock() {
                let _ = child.kill();
            }
        }
    }

    // ------------------------------------------------------------------ 时钟与定时器
    pub fn on_resize(&mut self, _w: i32, _h: i32) {
        self.invalidate();
    }

    pub fn on_paint(&mut self, hdc: HDC, w_px: i32, h_px: i32) {
        let pal = self.palette();
        let mut g = Gfx::new(hdc, self.scale, pal);
        self.hits.clear();
        self.combo_anchors.clear();
        self.dropdown_rect = None;
        self.field_metrics.clear();
        self.raw_metrics = None;
        let lw = (w_px as f64 / self.scale).round() as i32;
        let lh = (h_px as f64 / self.scale).round() as i32;
        super::paint::paint_all(self, &mut g, lw, lh);
    }

    fn update_clock(&mut self, force_repaint: bool) {
        let now = now_cn();
        let second = now.timestamp();
        if !force_repaint && second == self.last_second {
            return;
        }
        self.last_second = second;
        self.clock_text = now.format("%H:%M:%S").to_string();
        self.date_text = format!(
            "{} 年 {} 月 {} 日 · {}",
            now.format("%Y"),
            now.format("%m"),
            now.format("%d"),
            weekday_cn(now)
        );
        self.invalidate();
    }

    pub fn on_timer(&mut self) -> bool {
        self.drain_events();
        let now = Instant::now();
        let visible = !self.hwnd.is_null()
            && unsafe { IsWindowVisible(self.hwnd) != 0 && IsIconic(self.hwnd) == 0 };
        if visible {
            self.update_clock(false);
        }
        if let Some(due) = self.sms_req_at {
            if now >= due {
                self.sms_req_at = Some(Instant::now() + Duration::from_secs(1));
                self.maybe_handle_sms_request();
            }
        }
        if let Some(due) = self.startup_check_at {
            if now >= due {
                self.startup_check_at = None;
                self.check_updates();
            }
        }
        if let Some(due) = self.bootstrap_offer_at {
            if now >= due && !self.bootstrap_busy && !self.engine_ready() {
                let visible =
                    !self.hwnd.is_null() && unsafe { IsWindowVisible(self.hwnd) } != 0;
                if visible {
                    self.bootstrap_offer_at = None;
                    self.offer_engine_bootstrap();
                }
            }
        }
        if now >= self.scheduler_at {
            self.scheduler_at = Instant::now() + Duration::from_secs(60);
            self.scheduler_tick();
        }
        if let Some(deadline) = self.sms_deadline {
            if now >= deadline && self.sms.is_some() {
                let fallback = self.current_fmaa_mode() == "fallback"
                    && self.pending_run_force.is_some();
                self.sms_timeout_hit = true;
                if fallback {
                    self.set_status("验证码等待超时（2 分钟），正在关闭界面并改用 FMAA 兜底");
                    self.append_log("[登录] 验证码等待超过 2 分钟，准备关闭界面并改用 FMAA 兜底。\n");
                } else {
                    self.set_status("验证码等待超时（3 分钟），本次未签到");
                    self.append_log("[登录] 验证码等待超过 3 分钟，已取消本次登录。\n");
                }
                self.sms_cancel();
            }
        }
        self.quit_after_checkin_tick();
        let mut repaint = false;
        if let Some((_, _, at)) = &self.toast {
            if now.duration_since(*at) > Duration::from_millis(2600) {
                self.toast = None;
            }
            repaint = true;
        }
        if self.sms.is_some() || self.token_busy || self.update_busy || self.calendar_busy {
            repaint = true;
        }
        repaint && visible
    }

    fn drain_events(&mut self) {
        let mut repaint = false;
        loop {
            match self.rx.try_recv() {
                Ok(msg) => {
                    repaint = true;
                    self.handle_msg(msg);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }
        if repaint {
            self.invalidate();
        }
    }

    fn handle_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Log(text) => {
                if text.is_empty() {
                    return;
                }
                if core_app::login_needs_sms(&text) {
                    self.run_needs_sms = true;
                }
                self.append_log(&text);
                if let Some(status) = core_app::checkin_result_status(&text) {
                    if status == "success" || status == "vacation" {
                        self.run_outcome_ok = true;
                        self.run_outcome_status = Some(status);
                    } else if status == "failed" && self.run_outcome_status.is_none() {
                        self.run_outcome_status = Some("failed");
                    }
                }
            }
            Msg::EngineExit(code) => self.handle_engine_exit(code),
            Msg::EngineBootstrapDone(result) => {
                self.bootstrap_busy = false;
                match result {
                    Ok(()) => {
                        self.project_version = updater::read_project_version(&self.root);
                        self.set_status("上游签到项目已就绪");
                        self.append_log("[引擎] 上游签到项目下载完成。\n");
                        self.show_toast("上游签到项目已就绪", Level::Ok);
                    }
                    Err(error) => {
                        self.set_status("上游签到项目下载失败");
                        self.append_log(&format!("[引擎] 下载失败：{error}\n"));
                        self.error_box(
                            "下载签到引擎失败",
                            &format!(
                                "{error}\n\n请检查网络连接后重启程序重试，或手动把上游项目放到 fzu-auto-checkin-main/。"
                            ),
                        );
                    }
                }
            }
            Msg::TokenDone(token) => {
                let _ = self.finish_token_refresh(&token, "");
            }
            Msg::TokenError(error) => {
                let _ = self.finish_token_refresh("", &error);
            }
            Msg::SmsRequired { tip, phone, masked } => {
                // 计划任务或后台自动运行时需要验证码：显示程序窗口并弹出验证窗口。
                self.show_from_tray();
                self.show_page(Page::Config);
                self.token_busy = true;
                self.token_button_text = "等待验证码…".into();
                self.set_status("学校要求短信验证，请在弹窗中填写验证码");
                self.form.sms_phone = phone;
                self.form.sms_code.clear();
                self.sms = Some(SmsState {
                    tip,
                    masked,
                    status: String::new(),
                    error: false,
                    sent_at: None,
                    interval: 0,
                    sent: false,
                    sending: false,
                    verifying: false,
                    trust: true,
                });
                let wait = self.sms_wait_seconds();
                self.sms_deadline = Some(Instant::now() + Duration::from_secs(wait));
                self.sms_timeout_hit = false;
                self.focus = Some(Field::SmsCode);
                self.caret = 0;
                self.sel_anchor = None;
                self.field_scroll = 0;
            }
            Msg::SmsSent { interval, expire: _, masked } => {
                if let Some(sms) = &mut self.sms {
                    sms.sent = true;
                    sms.sent_at = Some(Instant::now());
                    sms.interval = interval.max(1);
                    sms.masked = masked.clone();
                    sms.status = "验证码已发送，请输入短信验证码后点击「确认验证码」".into();
                    sms.error = false;
                    sms.sending = false;
                    sms.verifying = false;
                }
                self.focus = Some(Field::SmsCode);
                self.caret = self.form.sms_code.chars().count();
                self.sel_anchor = None;
                self.field_scroll = 0;
                let wait = self.sms_wait_seconds();
                self.sms_deadline = Some(Instant::now() + Duration::from_secs(wait));
                self.set_status(&format!("验证码已发送至 {masked}"));
            }
            Msg::SmsSendError(message) | Msg::SmsRejected(message) => {
                if let Some(sms) = &mut self.sms {
                    sms.status = message;
                    sms.error = true;
                    sms.sending = false;
                    sms.verifying = false;
                }
                self.set_status("短信验证未完成，请查看弹窗提示");
            }
            Msg::SmsCancelled => self.cancelled_sms(),
            Msg::CalendarDone {
                title,
                source_url,
                items,
            } => {
                self.calendar_busy = false;
                let selected = vec![true; items.len()];
                self.picker = Some(Picker::Holiday {
                    title,
                    source_url,
                    holidays: items,
                    selected,
                });
            }
            Msg::CalendarError(message) => {
                self.calendar_busy = false;
                self.error_box("获取校历失败", &message);
            }
            Msg::FmaaDetectDone(info) => {
                self.fmaa_detect_pending = false;
                self.fmaa_addresses = info.addresses.clone();
                self.apply_fmaa_detect(&info);
                self.invalidate();
            }
            Msg::FmaaProbeDone(result) => self.finish_fmaa_probe(result),
            Msg::UpdateCheckDone(result) => {
                self.update_busy = false;
                match result {
                    Ok(info) => self.render_update_info(info),
                    Err(e) => {
                        self.update_state = "检查失败".into();
                        self.update_detail = e;
                    }
                }
            }
            Msg::UpdateApplyDone(result) => {
                self.update_busy = false;
                self.apply_enabled = false;
                match result {
                    Ok(r) => {
                        self.update_state = if r.success {
                            "更新完成".into()
                        } else {
                            "更新失败".into()
                        };
                        self.update_detail = r.message.clone();
                        self.last_update = None;
                        if r.success {
                            self.project_version = updater::read_project_version(&self.root);
                            self.info_box("更新完成", &r.message);
                        } else {
                            self.error_box("更新失败", &r.message);
                        }
                    }
                    Err(e) => {
                        self.update_state = "更新失败".into();
                        self.update_detail = e.clone();
                        self.error_box("更新失败", &e);
                    }
                }
            }
        }
    }
}

fn engine_bootstrap_env_disabled() -> bool {
    ["FZU_DESKTOP_NO_BOOTSTRAP", "FZU_DESKTOP_DISABLE_SCHEDULER"]
        .iter()
        .any(|key| std::env::var(key).map(|value| value == "1").unwrap_or(false))
}

fn parse_hhmm(text: &str) -> Option<(u8, u8)> {
    let mut parts = text.trim().split(':');
    let hour: u32 = parts.next()?.trim().parse().ok()?;
    let minute: u32 = parts.next()?.trim().parse().ok()?;
    if hour <= 23 && minute <= 59 {
        Some((hour as u8, minute as u8))
    } else {
        None
    }
}

fn char_to_byte(text: &str, char_idx: usize) -> usize {
    text.char_indices()
        .nth(char_idx)
        .map(|(i, _)| i)
        .unwrap_or(text.len())
}

fn time_sort_key(value: &str) -> (i32, i32, i32) {
    let parts: Vec<&str> = value.split(':').collect();
    let parse = |idx: usize, default: i32| -> i32 {
        parts
            .get(idx)
            .and_then(|p| p.trim().parse::<i32>().ok())
            .unwrap_or(default)
    };
    (parse(0, 99), parse(1, 99), parse(2, 0))
}

fn checkin_status_style(status: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match status {
        "success" => Some(("签到成功", "ok_soft", "ok")),
        "vacation" => Some(("假期免签", "ok_soft", "ok")),
        "failed" => Some(("任务未完成", "warn_soft", "warn")),
        "stopped" => Some(("已停止", "warn_soft", "warn")),
        _ => None,
    }
}

pub fn notify_label(value: &str) -> &str {
    match value {
        "serverchan" => "Server酱",
        "windows" => "Windows 系统",
        "none" => "不推送",
        "pushplus" => "PushPlus（已下线）",
        "bark" => "Bark（已下线）",
        "wecom" => "企业微信（已下线）",
        other => other,
    }
}

fn short_sha(sha: &str) -> &str {
    &sha[..sha.len().min(12)]
}

// ------------------------------------------------------------------ 原生文件/目录选择
fn pick_file(
    owner: HWND,
    title: &str,
    filter_label: &str,
    pattern: &str,
    initial_dir: &str,
) -> Option<String> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let title_w = wide(title);
    let dir_w = wide(initial_dir);
    let filter_w: Vec<u16> = format!("{filter_label}\0{pattern}\0所有文件\0*.*\0\0")
        .encode_utf16()
        .collect();
    let mut buf = vec![0u16; 1024];
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter_w.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrInitialDir = dir_w.as_ptr();
    ofn.lpstrTitle = title_w.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok != 0 {
        let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    } else {
        None
    }
}

fn pick_folder(owner: HWND, title: &str, initial_dir: &str) -> Option<String> {
    use windows_sys::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
        BROWSEINFOW,
    };
    let title_w = wide(title);
    let mut display = wide(initial_dir);
    let mut bi: BROWSEINFOW = unsafe { std::mem::zeroed() };
    bi.hwndOwner = owner;
    bi.lpszTitle = title_w.as_ptr();
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    bi.pszDisplayName = display.as_mut_ptr();
    let pidl = unsafe { SHBrowseForFolderW(&bi) };
    if pidl.is_null() {
        return None;
    }
    let mut path = [0u16; 1024];
    let ok = unsafe { SHGetPathFromIDListW(pidl, path.as_mut_ptr()) };
    if ok != 0 {
        let len = path.iter().position(|c| *c == 0).unwrap_or(path.len());
        Some(String::from_utf16_lossy(&path[..len]))
    } else {
        None
    }
}
