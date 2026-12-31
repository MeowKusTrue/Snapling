use crate::annotate::{
    self, Align, ArrowStyle, Count, Dash, DrawStyle, Head, Route, StepStyle, TextLook, TextStyle,
};
use crate::color::ColorFormat;
use crate::i18n::{t, tf};
use serde::Deserialize;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

static NOTICE: Mutex<Option<String>> = Mutex::new(None);

/// Written on first start; the comments are the hotkey documentation for now.
pub const TEMPLATE: &str = r#"# Snapling — настройки. Изменения применяются сразу после сохранения файла.

[hotkeys]
# Формат: модификаторы + клавиша через «+». Модификаторы: Ctrl, Alt, Shift, Win.
# Клавиши: A–Z, 0–9, F1–F24, PrintScreen, Space, Tab, Enter, Escape, Insert, Delete,
#          Home, End, PageUp, PageDown, Up, Down, Left, Right, Pause, ScrollLock,
#          Mouse4, Mouse5 (боковые кнопки мыши), Numpad0–Numpad9, VolumeUp, MediaPlayPause и др.
#          Любая другая клавиша — по коду: Vk + две hex-цифры, например VkB7.
# Пустая строка "" — действие без горячей клавиши.

# Выделить область (с подсветкой окон и элементов)
capture_region = "PrintScreen"
# Весь экран (все мониторы) сразу в буфер
capture_screen = "Shift+PrintScreen"
# Активное окно сразу в буфер
capture_window = "Alt+PrintScreen"
# Повторить последнюю выделенную область
repeat_region = "Ctrl+PrintScreen"
# Выделение откроется через [capture] delay секунд
delayed = ""
# Запись области: первое нажатие выбирает область, второе останавливает
record = ""
# Выделить область и снять её с прокруткой
long_shot = ""
# Выделить область и сразу распознать текст
recognize = ""
# Выделить область и сразу распознать и перевести
translate = ""
# Сохранить последние секунды экрана из повтора (нужен [replay] enabled)
save_replay = "Ctrl+Alt+F10"
# Записать весь монитор из [record] monitor, без выбора области
record_screen = ""
# Сохранить повтор, сжать до [record] share_mb и положить файл в буфер (Ctrl+V в мессенджере)
share_clip = "Ctrl+Alt+F11"
# Поставить метку на запись или повтор; метки видны в окне обрезки
mark = "Ctrl+Alt+F12"

[save]
# Папка для снимков. Пусто — «Изображения\Snapling».
# Путь в одинарных кавычках: dir = 'E:\Photos' (или с прямыми слешами: "E:/Photos").
dir = ''
# Формат: "png" (без потерь), "webp" (без потерь, меньше), "jpeg" (с потерями).
format = "png"
# Качество JPEG, 1–100.
jpeg_quality = 90
# Имя файла без расширения. {yyyy} {MM} {dd} {HH} {mm} {ss} — дата и время, {app} — программа.
# «/» создаёт подпапки.
name = "{yyyy}-{MM}/Snapling_{yyyy}-{MM}-{dd}_{HH}-{mm}-{ss}_{app}"
# Сохранять каждый скопированный снимок в папку автоматически.
auto_save = true
# Рядом со снимком из редактора — проект .snapling.json: стрелки и текст можно поправить позже.
project = true

[capture]
# Копировать снимок в буфер после Shift/Alt/Ctrl+PrtScn. Enter в выделении копирует всегда.
copy = true
# Открывать редактор после снимка по Shift/Alt/Ctrl+PrtScn.
open_editor = false
# Выделил — сразу скопировано и закрыто, без панели действий.
instant_copy = false
# Секунды до снимка с задержкой.
delay = 3
# Лупа у курсора, пока выбираешь область. Клавиша I копирует цвет под курсором.
loupe = true
# Текст в выделении сразу переводится поверх, как в Google Lens. Клавиша T в выделении.
translate = false
# Формат цвета: "hex", "rgb", "hsl", "hsv", "cmyk".
color_format = "hex"
# Уведомление после снимка: миниатюра и кнопки.
toast = true
# Угол уведомления: "bottom-right", "bottom-left", "top-right", "top-left", "free" — своё место (перетащите уведомление).
toast_corner = "bottom-right"
# Монитор уведомления: -1 — где курсор, 0 — основной, иначе номер из \.\DISPLAYn.
toast_monitor = -1
# Сколько секунд показывать уведомление, 2–60. Пока курсор на нём, оно не исчезает.
toast_seconds = 5
# Курсор мыши на снимке.
cursor = false

[blur]
# Размытие кистью при запуске: false — кубики, true — гаусс. Сила 0, 1 или 2.
gauss = false
strength = 0

[draw]
# Концы стрелки: "sharp" (острый), "soft" (мягкий), "hollow" (полый), "wedge" (клин),
# "dot" (точка), "bar" (черта), "none" (без наконечника).
head = "sharp"
tail = "none"
# Линия стрелки: "solid", "dash", "dots". Форма: "line", "arc", "elbow".
dash = "solid"
route = "line"
# Стрелка от руки вместо прямой.
free = false
# Нумерация: "solid" (контрастный круг), "ring", "shadow", "square", "pin", "diamond", "label", "outline",
# "hex", "bubble", "target", "bare".
step = "solid"
# Чем нумеровать: "digits", "letters", "roman".
count = "digits"
# Стиль надписи: "outline", "plain", "plate", "light", "frame", "shadow", "marker", "bubble".
text = "outline"
bold = false
italic = false
align = "left"
# Цвет, размер и прозрачность каждого инструмента: программа запоминает их сама.
looks = ""
# Шрифт текста, имя из системы. Пусто — встроенный.
font = ''

[record]
# Формат записи: "gif" или "mp4".
format = "gif"
# Кадров в секунду: GIF — 10, 15, 30; MP4 — 15, 30, 60, 90, 120, 144, 165, 200
# (не больше частоты монитора).
fps = 15
# Размер MP4: "source", "2160p", "1440p", "1080p", "720p", "half". Вверх не растягивается.
scale = "source"
# Монитор для записи всего экрана: 0 — основной, иначе номер из \.\DISPLAYn.
monitor = 0
# Запись останавливается сама через столько секунд. 0 — только вручную.
max_seconds = 0
# Показывать курсор на записи.
cursor = true
# Секунды отсчёта перед началом записи, 0 — сразу.
countdown = 0
# Качество MP4: 0 — низкое, 1 — среднее, 2 — высокое.
quality = 1
# Звук в MP4: то, что играет в колонках, и микрофон. В GIF звука нет.
system_audio = true
mic = false
# Только MP4 с системным звуком и микрофоном: дорожка 1 — общий звук, 2 — система, 3 — микрофон.
split_audio = false
# Запись и скриншоты на мониторе с HDR: переводить в SDR, иначе цвета тусклые.
hdr_tonemap = true
# Звук системы: all — весь, only — только приложение exe, except — всё, кроме него.
app_audio = "all"
# Только MP4: подсвечивать клики мыши кольцом.
clicks = false
# Только MP4: клавиши внизу кадра. "off" — нет, "shortcuts" — только сочетания (Ctrl+S, Esc, F5),
# "all" — всё, что печатаете, включая пароли.
keys = "off"
# Только MP4: камера приближается к кликам и следует за курсором.
zoom = false
# Во сколько раз приближать, 1.25–4.
zoom_level = 2.0
# Только MP4: «Студия» — запись без курсора, с логом курсора и кликов рядом. Курсор, зум и фон
# делаются в редакторе. Автозум и подсветка кликов на самой записи выключаются.
studio = false
# Кнопка «Сжать» у готового MP4: во сколько МБ уложиться.
share_mb = 10
# Только MP4: битрейт видео, Мбит/с. 0 — по quality.
video_mbps = 0
# Только MP4: ключевой кадр раз в столько секунд, 1–10. 0 — по умолчанию (2 с). В повторе не действует.
keyframe_secs = 0
# Только MP4: битрейт звука, кбит/с: 96, 128, 160, 192.
audio_kbps = 192
# Кодировщик H.264: "auto", "hardware" (без видеокарты запись не начнётся) или "software".
encoder = "auto"
# Только MP4: картинка с веб-камеры в углу кадра. Камера включается только на время записи.
webcam = false
# Угол: "bottom-right", "bottom-left", "top-right", "top-left".
webcam_corner = "bottom-right"
# Размер по высоте кадра, % от 10 до 50.
webcam_size = 25
# Форма: "rect", "rounded", "circle", "square". Без строки — круг.
# webcam_shape = "circle"
# Отразить по горизонтали, как в зеркале.
webcam_mirror = true
# Тонкая белая рамка по краю.
webcam_border = false
# Чистое видео камеры отдельным файлом «имя.webcam.mp4» рядом с записью. Работает и без webcam.
webcam_file = false

[replay]
# Повтор экрана: последние секунды всегда в памяти, по Ctrl+Alt+F10 уходят в MP4.
enabled = false
# Сколько секунд хранить, 15–1800.
seconds = 60
# Кадров в секунду повтора.
fps = 60
# Потолок памяти, 16–4096 МБ.
max_mb = 512
# Микрофон в повторе. Системный звук берётся из [record] system_audio.
mic = false
# Включать повтор само, пока в фокусе полноэкранная игра (через минуту после выхода выключится).
auto_games = false
# Значок поверх экрана, пока пишется повтор: точка, при наведении — кнопка «Сохранить».
# Не попадает в запись и скриншоты. Перетаскивается мышью, место запоминается.
badge = true
# Размер значка в процентах, 75–250.
badge_size = 125

[app_audio]
# Имя программы для app_audio = "only" или "except", например "chrome.exe".
exe = ""

[audio]
# Устройства звука: id из настроек. Пусто — по умолчанию в Windows. Звук отдельной программы от выбора не зависит.
output = ""
input = ""
# Микрофон в один канал: одинаково в обоих ушах.
mic_mono = false

[webcam]
# Камера для [record] webcam: ссылка устройства, выбирается в настройках. Пусто — первая найденная.
device = ""

[history]
# Сколько дней хранить записи галереи, 0 — всегда.
keep_days = 0
# Вместе с записью отправлять файл снимка в корзину.
delete_files = false

[sound]
enabled = true
# Набор: "soft" (мягкий), "real" (реалистичный), "system" (системный, как в Linux), "bits" (React Bits).
pack = "soft"
# Свои звуки, файлы WAV. Пусто — звук из набора.
capture_file = ''
copy_file = ''
error_file = ''
# Громкость 0–100.
volume = 60
# Без звуков, пока запущена игра на весь экран.
mute_in_games = true
# Звук, пока тянешь рамку: "off", "ticks" (счётчик), "crackle" (треск), "rubber" (резинка).
select = "off"

[privacy]
# Прятать выделение от демонстрации экрана и записи (Discord, OBS, Teams). Windows 10 2004+.
hide_from_capture = true
# Прятать окна Snapling (редактор, настройки, галерея) — тогда их не заскринить и самим Snapling.
hide_windows = false
# Окна этих программ закрываются на скриншотах и записи, например ["KeePassXC.exe"].
hide_apps = []

[ocr]
# Язык распознавания текста (O в выделении): "auto" — по языкам Windows, или "ru", "en".
language = "auto"
# Движок: "windows" — встроенный, быстрый; "paddle" — PaddleOCR, модель ~11 МБ скачивается с вопросом.
# Оба работают без интернета.
engine = "windows"
# Показывать окно с текстом после распознавания. Текст в любом случае попадает в буфер.
panel = true

[translate]
# Онлайн-перевод. "off" — только офлайн (модели на компьютере).
# "deepl", "yandex", "google" — в окне перевода появится кнопка сервиса: текст уходит туда только
# по её нажатию. Ключ API вводится в окне перевода и хранится в диспетчере учётных данных
# Windows, не здесь.
online = "off"
# Язык перевода: "ru", "en", "de", "fr", "es", "it", "pt", "uk", "pl", "nl", "tr", "zh", "ja", "ko".
target = "ru"

[upload]
# Загрузка снимка по кнопке «Ссылка». "off" — выключено, "imgur" — Imgur (свой Client-ID),
# "custom" — свой сервер в формате ShareX. Ключи хранятся в диспетчере учётных данных, не здесь.
host = "off"
# Для "custom": адрес, имя поля файла и путь к ссылке в JSON-ответе, например "data.url".
url = ""
field = "file"
link_path = "url"
# Согласие на загрузку уже спрошено.
asked = false

[ui]
# Язык: "en", "ru", "auto" — как в системе, или свой файл из папки i18n рядом с этим файлом.
language = "auto"
# Тема окон: "system", "dark", "light", "black".
theme = "system"
# Значок в трее: "auto" — под цвет панели задач, "white", "black".
tray_icon = "auto"
# С какой стороны выезжают настройки: "right" или "left".
panel_side = "right"
# С какой стороны панели меню разделов: "left" или "right".
nav_side = "left"
# Ширина панели настроек, край панели можно тянуть мышью.
panel_width = 960
# Экран приветствия уже показан.
welcomed = false
# Отключить зависающее Win+Shift+S уже предложено.
asked_snip = false
"#;

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub hotkeys: Hotkeys,
    pub save: Save,
    pub capture: Capture,
    pub record: Record,
    pub replay: ReplayCfg,
    pub app_audio: AppAudioCfg,
    pub webcam: WebcamCfg,
    pub audio: AudioCfg,
    pub history: HistoryCfg,
    pub sound: SoundCfg,
    pub privacy: Privacy,
    pub ocr: Ocr,
    pub translate: Translate,
    pub upload: Upload,
    pub blur: Blur,
    pub draw: DrawCfg,
    pub ui: Ui,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordFormat {
    #[default]
    Gif,
    Mp4,
}

impl RecordFormat {
    pub fn extension(self) -> &'static str {
        match self {
            RecordFormat::Gif => "gif",
            RecordFormat::Mp4 => "mp4",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Encoder {
    #[default]
    Auto,
    Hardware,
    Software,
}

impl Encoder {
    pub const ALL: [Encoder; 3] = [Encoder::Auto, Encoder::Hardware, Encoder::Software];

    pub fn key(self) -> &'static str {
        match self {
            Encoder::Auto => "auto",
            Encoder::Hardware => "hardware",
            Encoder::Software => "software",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub enum Scale {
    #[default]
    #[serde(rename = "source")]
    Source,
    #[serde(rename = "2160p")]
    P2160,
    #[serde(rename = "1440p")]
    P1440,
    #[serde(rename = "1080p")]
    P1080,
    #[serde(rename = "720p")]
    P720,
    #[serde(rename = "half")]
    Half,
}

impl Scale {
    pub const ALL: [Scale; 6] = [
        Scale::Source,
        Scale::P2160,
        Scale::P1440,
        Scale::P1080,
        Scale::P720,
        Scale::Half,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Scale::Source => "source",
            Scale::P2160 => "2160p",
            Scale::P1440 => "1440p",
            Scale::P1080 => "1080p",
            Scale::P720 => "720p",
            Scale::Half => "half",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Scale::Source => t("Исходное"),
            Scale::Half => t("Половина"),
            _ => self.key(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(default)]
pub struct Record {
    pub format: RecordFormat,
    pub fps: u32,
    pub max_seconds: u32,
    pub cursor: bool,
    pub countdown: u32,
    /// MP4 bitrate step: 0 low, 1 medium, 2 high.
    pub quality: u8,
    /// MP4 only: what the speakers play.
    pub system_audio: bool,
    /// MP4 only: the default microphone.
    pub mic: bool,
    /// MP4 only: speakers and microphone also on tracks of their own.
    pub split_audio: bool,
    /// Monitor in Windows HDR mode: tone-map to SDR instead of dim colours.
    pub hdr_tonemap: bool,
    /// MP4 only: which programs' sound goes in; the program is `[app_audio] exe`.
    pub app_audio: AppAudio,
    pub scale: Scale,
    pub monitor: u32,
    /// MP4 only: rings around mouse clicks.
    pub clicks: bool,
    /// MP4 only: pressed keys in a pill at the bottom.
    pub keys: KeysMode,
    /// MP4 only: the view zooms to clicks and follows the cursor.
    pub zoom: bool,
    /// How many times `zoom` magnifies, 1.25..4.
    pub zoom_level: f32,
    /// MP4 only: no cursor in the picture, a log of it beside the file for the editor.
    pub studio: bool,
    /// «Сжать» on a finished MP4: the size to fit, MB.
    pub share_mb: u32,
    /// MP4 only: video Mbit/s; 0 picks one from `quality`.
    pub video_mbps: u32,
    /// MP4 only: seconds between key frames, 1..10; 0 is 2 s.
    pub keyframe_secs: u32,
    /// MP4 only: AAC kbit/s, 96..192.
    pub audio_kbps: u32,
    pub encoder: Encoder,
    /// MP4 only: the webcam in a corner of the frame.
    pub webcam: bool,
    pub webcam_corner: Corner,
    /// Height of the webcam picture, % of the frame, 10..50.
    pub webcam_size: u32,
    /// Old `webcam_circle`: read only when `webcam_shape` is not set.
    pub webcam_circle: Option<bool>,
    pub webcam_shape: Option<WebcamShape>,
    pub webcam_mirror: bool,
    pub webcam_border: bool,
    /// MP4 only: the raw camera video also in `<name>.webcam.mp4` beside the recording.
    pub webcam_file: bool,
}

impl Record {
    pub fn shape(&self) -> WebcamShape {
        self.webcam_shape.unwrap_or(match self.webcam_circle {
            Some(false) => WebcamShape::Rounded,
            _ => WebcamShape::Circle,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WebcamShape {
    Rect,
    Rounded,
    #[default]
    Circle,
    Square,
}

impl WebcamShape {
    pub const ALL: [WebcamShape; 4] = [
        WebcamShape::Rect,
        WebcamShape::Rounded,
        WebcamShape::Circle,
        WebcamShape::Square,
    ];

    pub fn key(self) -> &'static str {
        match self {
            WebcamShape::Rect => "rect",
            WebcamShape::Rounded => "rounded",
            WebcamShape::Circle => "circle",
            WebcamShape::Square => "square",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    #[default]
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
    /// Where the user dropped it (`[capture] toast_pos`); only the notification uses it.
    Free,
}

impl Corner {
    pub const ALL: [Corner; 4] = [
        Corner::BottomRight,
        Corner::BottomLeft,
        Corner::TopRight,
        Corner::TopLeft,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Corner::BottomRight => "bottom-right",
            Corner::BottomLeft => "bottom-left",
            Corner::TopRight => "top-right",
            Corner::TopLeft => "top-left",
            Corner::Free => "free",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct AudioCfg {
    pub output: String,
    pub input: String,
    pub mic_mono: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct WebcamCfg {
    pub device: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppAudio {
    #[default]
    All,
    Only,
    Except,
}

impl AppAudio {
    pub fn key(self) -> &'static str {
        match self {
            AppAudio::All => "all",
            AppAudio::Only => "only",
            AppAudio::Except => "except",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct AppAudioCfg {
    pub exe: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeysMode {
    #[default]
    Off,
    Shortcuts,
    All,
}

impl KeysMode {
    pub fn key(self) -> &'static str {
        match self {
            KeysMode::Off => "off",
            KeysMode::Shortcuts => "shortcuts",
            KeysMode::All => "all",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct ReplayCfg {
    pub enabled: bool,
    pub seconds: u32,
    pub fps: u32,
    pub max_mb: u32,
    pub mic: bool,
    pub auto_games: bool,
    pub badge: bool,
    /// Where the badge was dropped, desktop pixels; none: top right of the primary monitor.
    pub badge_pos: Option<[i32; 2]>,
    /// Badge size, percent.
    pub badge_size: u32,
}

impl Default for ReplayCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            seconds: 60,
            fps: 60,
            max_mb: 512,
            mic: false,
            auto_games: false,
            badge: true,
            badge_pos: None,
            badge_size: 125,
        }
    }
}

impl Default for Record {
    fn default() -> Self {
        Self {
            format: RecordFormat::Gif,
            fps: 15,
            max_seconds: 0,
            cursor: true,
            countdown: 0,
            quality: 1,
            system_audio: true,
            mic: false,
            split_audio: false,
            hdr_tonemap: true,
            app_audio: AppAudio::All,
            scale: Scale::Source,
            monitor: 0,
            clicks: false,
            keys: KeysMode::Off,
            zoom: false,
            zoom_level: 2.0,
            studio: false,
            share_mb: 10,
            video_mbps: 0,
            keyframe_secs: 0,
            audio_kbps: 192,
            encoder: Encoder::Auto,
            webcam: false,
            webcam_corner: Corner::BottomRight,
            webcam_size: 25,
            webcam_circle: None,
            webcam_shape: None,
            webcam_mirror: true,
            webcam_border: false,
            webcam_file: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct HistoryCfg {
    pub keep_days: u32,
    pub delete_files: bool,
}

/// Starting style of the blur brush.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct Blur {
    pub gauss: bool,
    pub strength: u8,
}

/// Look of new shapes, shared by the overlay and the editor.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct DrawCfg {
    pub head: Head,
    pub free: bool,
    pub to_start: bool,
    pub tail: Head,
    pub dash: Dash,
    pub route: Route,
    pub step: StepStyle,
    pub count: Count,
    pub font: String,
    pub text: TextStyle,
    pub bold: bool,
    pub italic: bool,
    pub align: Align,
    /// See `annotate::looks_from_str`.
    pub looks: String,
}

impl Default for DrawCfg {
    fn default() -> Self {
        Self::from(DrawStyle::NEW)
    }
}

impl From<DrawStyle> for DrawCfg {
    fn from(s: DrawStyle) -> Self {
        let arrow = s.arrow.plain();
        Self {
            head: arrow.head,
            free: s.free,
            to_start: false,
            tail: arrow.tail,
            dash: arrow.dash,
            route: arrow.route,
            step: s.step,
            count: s.count,
            font: s.font.into(),
            text: s.text.style,
            bold: s.text.bold,
            italic: s.text.italic,
            align: s.text.align,
            looks: annotate::looks_to_string(&s.looks),
        }
    }
}

impl DrawCfg {
    pub fn style(&self) -> DrawStyle {
        DrawStyle {
            arrow: ArrowStyle {
                head: self.head,
                to_start: self.to_start,
                tail: self.tail,
                dash: self.dash,
                route: self.route,
                ..ArrowStyle::NEW
            }
            .plain(),
            free: self.free,
            step: self.step,
            count: self.count,
            font: crate::fonts::intern(&self.font),
            text: TextLook {
                style: self.text,
                bold: self.bold,
                italic: self.italic,
                align: self.align,
            },
            looks: annotate::looks_from_str(&self.looks),
        }
    }

    /// Written before the two ends of an arrow had their own keys.
    pub fn is_old(&self) -> bool {
        self.to_start || self.head == Head::Double
    }

    /// Writes what differs from these values. The editor and the overlay may both be open, so
    /// tools whose look did not change here keep the one in the file.
    pub fn store(&self, path: &Path, new: DrawStyle) -> Result<(), String> {
        let mut looks = new.looks;
        let mut new = Self::from(new);
        if self.looks != new.looks {
            let was = annotate::looks_from_str(&self.looks);
            let filed = Config::load_or_create(path)?.draw.style().looks;
            for (i, look) in looks.iter_mut().enumerate() {
                if *look == was[i] {
                    *look = filed[i];
                }
            }
            new.looks = annotate::looks_to_string(&looks);
        }
        let mut pairs: Vec<(&str, toml::Value)> = Vec::new();
        let mut put = |key, changed: bool, value: toml::Value| {
            if changed {
                pairs.push((key, value));
            }
        };
        put("head", self.head != new.head, new.head.key().into());
        put("tail", self.tail != new.tail, new.tail.key().into());
        put("dash", self.dash != new.dash, new.dash.key().into());
        put("route", self.route != new.route, new.route.key().into());
        put("free", self.free != new.free, new.free.into());
        put("to_start", self.to_start, false.into());
        put("step", self.step != new.step, new.step.key().into());
        put("count", self.count != new.count, new.count.key().into());
        put("font", self.font != new.font, new.font.into());
        put("text", self.text != new.text, new.text.key().into());
        put("bold", self.bold != new.bold, new.bold.into());
        put("italic", self.italic != new.italic, new.italic.into());
        put("align", self.align != new.align, new.align.key().into());
        put("looks", self.looks != new.looks, new.looks.into());
        if pairs.is_empty() {
            return Ok(());
        }
        Config::update_many(path, "draw", &pairs)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    System,
    Dark,
    Light,
    /// Pure black, for OLED screens.
    Black,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Ui {
    pub language: String,
    pub theme: Theme,
    pub tray_icon: TrayIcon,
    pub panel_side: PanelSide,
    pub nav_side: PanelSide,
    pub panel_width: u32,
    pub welcomed: bool,
    /// Turning off a hanging Win+Shift+S has been offered.
    pub asked_snip: bool,
    /// Asks GitHub for a new version at start and offers to install it. Off: nothing leaves the
    /// machine unasked.
    pub check_updates: bool,
    /// Windows: what happens with a version once it is found.
    pub update_mode: UpdateMode,
    /// Linux user installs only; applies at startup when no editor/capture is open.
    pub auto_update: bool,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            language: "auto".into(),
            theme: Theme::default(),
            tray_icon: TrayIcon::default(),
            panel_side: PanelSide::default(),
            nav_side: PanelSide::Left,
            panel_width: 960,
            welcomed: false,
            asked_snip: false,
            check_updates: true,
            update_mode: UpdateMode::default(),
            auto_update: false,
        }
    }
}

/// `[ui] update_mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateMode {
    /// Tells about it; downloads on a press.
    Notify,
    /// Downloads ahead and offers to restart.
    #[default]
    Download,
    /// Installs by itself while nobody is at the computer.
    Auto,
}

/// Side the settings panel slides in from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelSide {
    Left,
    #[default]
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrayIcon {
    #[default]
    Auto,
    White,
    Black,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Capture {
    pub copy: bool,
    pub open_editor: bool,
    pub instant_copy: bool,
    pub delay: u32,
    pub loupe: bool,
    /// Not used since 1.15.1; files written before have it.
    pub picker: bool,
    /// Live translation over the selection (T).
    pub translate: bool,
    pub color_format: ColorFormat,
    /// Where the tool rail was dragged, on the desktop.
    pub rail: Option<[i32; 2]>,
    pub toast: bool,
    pub toast_corner: Corner,
    pub toast_monitor: i32,
    /// Seconds on screen, clamped to 2..=60 when used.
    pub toast_seconds: u32,
    /// Top left on the desktop, for `toast_corner = "free"`.
    pub toast_pos: Option<[i32; 2]>,
    pub cursor: bool,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            copy: true,
            open_editor: false,
            instant_copy: false,
            delay: 3,
            loupe: true,
            picker: false,
            translate: false,
            color_format: ColorFormat::Hex,
            rail: None,
            toast: true,
            toast_corner: Corner::BottomRight,
            toast_monitor: -1,
            toast_seconds: 5,
            toast_pos: None,
            cursor: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SoundPack {
    #[default]
    Soft,
    Real,
    System,
    /// React Bits Sound Lab exports, see assets/sounds/LICENSE-reactbits.md.
    Bits,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct SoundCfg {
    pub enabled: bool,
    pub pack: SoundPack,
    /// Own WAV files; empty = the pack's sound.
    pub capture_file: String,
    pub copy_file: String,
    pub error_file: String,
    pub volume: u8,
    pub mute_in_games: bool,
    /// Sound while a selection is being stretched.
    pub select: SelectSound,
}

/// Sound of a selection growing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SelectSound {
    #[default]
    Off,
    /// A counter clicking over.
    Ticks,
    Crackle,
    /// A rubber band pulled tighter.
    Rubber,
}

impl SelectSound {
    pub const ALL: [SelectSound; 4] = [
        SelectSound::Off,
        SelectSound::Ticks,
        SelectSound::Crackle,
        SelectSound::Rubber,
    ];

    pub fn key(self) -> &'static str {
        match self {
            SelectSound::Off => "off",
            SelectSound::Ticks => "ticks",
            SelectSound::Crackle => "crackle",
            SelectSound::Rubber => "rubber",
        }
    }
}

impl Default for SoundCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            pack: SoundPack::default(),
            capture_file: String::new(),
            copy_file: String::new(),
            error_file: String::new(),
            volume: 60,
            mute_in_games: true,
            select: SelectSound::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Privacy {
    pub hide_from_capture: bool,
    pub hide_windows: bool,
    pub hide_apps: Vec<String>,
}

impl Default for Privacy {
    fn default() -> Self {
        Self {
            hide_from_capture: true,
            hide_windows: false,
            hide_apps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Online {
    #[default]
    Off,
    Deepl,
    Yandex,
    Google,
    /// Free and without a key.
    Mymemory,
}

impl Online {
    pub const ALL: [Online; 5] = [
        Online::Off,
        Online::Mymemory,
        Online::Deepl,
        Online::Yandex,
        Online::Google,
    ];

    /// As in the config file.
    pub fn key(self) -> &'static str {
        match self {
            Online::Off => "off",
            Online::Deepl => "deepl",
            Online::Yandex => "yandex",
            Online::Google => "google",
            Online::Mymemory => "mymemory",
        }
    }

    pub fn needs_key(self) -> bool {
        !matches!(self, Online::Off | Online::Mymemory)
    }

    /// Shown in the window; also names the key in Credential Manager.
    pub fn name(self) -> &'static str {
        match self {
            Online::Off => "",
            Online::Deepl => "DeepL",
            Online::Yandex => "Yandex",
            Online::Google => "Google",
            Online::Mymemory => "MyMemory",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Translate {
    pub online: Online,
    pub target: String,
}

impl Default for Translate {
    fn default() -> Self {
        Self {
            online: Online::Off,
            target: "ru".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UploadHost {
    #[default]
    Off,
    Imgur,
    Custom,
}

impl UploadHost {
    /// Credential Manager name of the host's secret.
    pub fn secret(self) -> &'static str {
        match self {
            UploadHost::Imgur => "IMGUR_CLIENT_ID",
            _ => "UPLOAD_TOKEN",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Upload {
    pub host: UploadHost,
    pub url: String,
    pub field: String,
    pub link_path: String,
    pub asked: bool,
}

impl Default for Upload {
    fn default() -> Self {
        Self {
            host: UploadHost::Off,
            url: String::new(),
            field: "file".into(),
            link_path: "url".into(),
            asked: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Ocr {
    pub language: String,
    pub engine: Engine,
    pub panel: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Windows,
    Paddle,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Engine::Windows => "Windows OCR",
            Engine::Paddle => "PaddleOCR",
        }
    }
}

impl Default for Ocr {
    fn default() -> Self {
        Self {
            language: "auto".into(),
            engine: Engine::default(),
            panel: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Png,
    Webp,
    Jpeg,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Webp => "webp",
            Format::Jpeg => "jpg",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Save {
    /// Empty: the platform's Pictures folder + `Snapling`.
    pub dir: String,
    pub format: Format,
    pub jpeg_quality: u8,
    pub name: String,
    pub auto_save: bool,
    /// The editor writes `*.snapling.json` next to what it saves.
    pub project: bool,
}

impl Default for Save {
    fn default() -> Self {
        Self {
            dir: String::new(),
            format: Format::Png,
            jpeg_quality: 90,
            name: "{yyyy}-{MM}/Snapling_{yyyy}-{MM}-{dd}_{HH}-{mm}-{ss}_{app}".into(),
            auto_save: true,
            project: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    pub capture_region: String,
    pub capture_screen: String,
    pub capture_window: String,
    pub repeat_region: String,
    pub delayed: String,
    pub record: String,
    pub long_shot: String,
    pub recognize: String,
    pub translate: String,
    pub save_replay: String,
    pub record_screen: String,
    pub share_clip: String,
    pub mark: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            capture_region: "PrintScreen".into(),
            capture_screen: "Shift+PrintScreen".into(),
            capture_window: "Alt+PrintScreen".into(),
            repeat_region: "Ctrl+PrintScreen".into(),
            delayed: String::new(),
            record: String::new(),
            long_shot: String::new(),
            recognize: String::new(),
            translate: String::new(),
            save_replay: "Ctrl+Alt+F10".into(),
            record_screen: String::new(),
            share_clip: "Ctrl+Alt+F11".into(),
            mark: "Ctrl+Alt+F12".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    CaptureRegion,
    CaptureScreen,
    CaptureWindow,
    RepeatRegion,
    DelayedRegion,
    Record,
    LongShot,
    RecognizeText,
    TranslateText,
    SaveReplay,
    RecordScreen,
    ShareClip,
    Mark,
}

impl Action {
    pub const ALL: [Action; 13] = [
        Action::CaptureRegion,
        Action::CaptureScreen,
        Action::CaptureWindow,
        Action::RepeatRegion,
        Action::DelayedRegion,
        Action::Record,
        Action::LongShot,
        Action::RecognizeText,
        Action::TranslateText,
        Action::SaveReplay,
        Action::RecordScreen,
        Action::ShareClip,
        Action::Mark,
    ];

    /// Key in the `[hotkeys]` section.
    pub fn key(self) -> &'static str {
        match self {
            Action::CaptureRegion => "capture_region",
            Action::CaptureScreen => "capture_screen",
            Action::CaptureWindow => "capture_window",
            Action::RepeatRegion => "repeat_region",
            Action::DelayedRegion => "delayed",
            Action::Record => "record",
            Action::LongShot => "long_shot",
            Action::RecognizeText => "recognize",
            Action::TranslateText => "translate",
            Action::SaveReplay => "save_replay",
            Action::RecordScreen => "record_screen",
            Action::ShareClip => "share_clip",
            Action::Mark => "mark",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Action::CaptureRegion => t("Выделить область"),
            Action::CaptureScreen => t("Весь экран"),
            Action::CaptureWindow => t("Активное окно"),
            Action::RepeatRegion => t("Повторить область"),
            Action::DelayedRegion => t("Снимок с задержкой"),
            Action::Record => t("Запись области"),
            Action::LongShot => t("Длинный снимок"),
            Action::RecognizeText => t("Распознать текст"),
            Action::TranslateText => t("Текст + перевод"),
            Action::SaveReplay => t("Сохранить повтор"),
            Action::RecordScreen => t("Запись экрана"),
            Action::ShareClip => t("Клип в буфер"),
            Action::Mark => t("Метка в записи"),
        }
    }
}

impl Hotkeys {
    pub fn combo(&self, a: Action) -> &str {
        match a {
            Action::CaptureRegion => &self.capture_region,
            Action::CaptureScreen => &self.capture_screen,
            Action::CaptureWindow => &self.capture_window,
            Action::RepeatRegion => &self.repeat_region,
            Action::DelayedRegion => &self.delayed,
            Action::Record => &self.record,
            Action::LongShot => &self.long_shot,
            Action::RecognizeText => &self.recognize,
            Action::TranslateText => &self.translate,
            Action::SaveReplay => &self.save_replay,
            Action::RecordScreen => &self.record_screen,
            Action::ShareClip => &self.share_clip,
            Action::Mark => &self.mark,
        }
    }

    pub fn set_combo(&mut self, a: Action, combo: String) {
        *match a {
            Action::CaptureRegion => &mut self.capture_region,
            Action::CaptureScreen => &mut self.capture_screen,
            Action::CaptureWindow => &mut self.capture_window,
            Action::RepeatRegion => &mut self.repeat_region,
            Action::DelayedRegion => &mut self.delayed,
            Action::Record => &mut self.record,
            Action::LongShot => &mut self.long_shot,
            Action::RecognizeText => &mut self.recognize,
            Action::TranslateText => &mut self.translate,
            Action::SaveReplay => &mut self.save_replay,
            Action::RecordScreen => &mut self.record_screen,
            Action::ShareClip => &mut self.share_clip,
            Action::Mark => &mut self.mark,
        } = combo;
    }
}

impl Config {
    /// Missing file: writes the commented template. Unreadable settings: the last good copy
    /// `.bak`, else defaults; the file itself stays, a copy of it goes to `.broken`.
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                put(path, TEMPLATE.as_bytes())?;
                TEMPLATE.into()
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        match check(path, &bytes) {
            Ok((text, cfg)) => {
                let bak = path.with_extension("toml.bak");
                if !text.trim().is_empty() && !bak.exists() {
                    // A folder that cannot be written has other troubles than a missing copy.
                    let _ = put(&bak, &bytes);
                }
                Ok(cfg)
            }
            Err(e) => recover(path, &bytes, &e).map(|(_, cfg)| cfg),
        }
    }

    /// For polling: a half-typed file is an error, nothing is restored or written.
    pub fn reload(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        check(path, &bytes).map(|(_, cfg)| cfg)
    }

    /// What to tell the user after a broken file was set aside; given out once.
    pub fn take_notice() -> Option<String> {
        NOTICE.lock().ok()?.take()
    }

    /// Settings from a file the user picked. A foreign TOML would parse into plain defaults and
    /// wipe everything, so it must share at least one section and key with the template.
    pub fn import(text: &str) -> Result<Self, String> {
        let table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        let known: toml::Table = toml::from_str(TEMPLATE).map_err(|e| e.to_string())?;
        let ours = table.iter().any(|(name, section)| {
            let keys = known.get(name).and_then(toml::Value::as_table);
            keys.zip(section.as_table())
                .is_some_and(|(k, s)| s.keys().any(|key| k.contains_key(key)))
        });
        if !ours {
            return Err(t("это не настройки Snapling").into());
        }
        toml::from_str(text).map_err(|e| e.to_string())
    }

    /// Changes one key in the file, keeping comments. A value that does not fit is not
    /// written. The tray notices the new mtime and applies it.
    pub fn update(
        path: &Path,
        section: &str,
        key: &str,
        value: impl Into<toml::Value>,
    ) -> Result<(), String> {
        Self::update_many(path, section, &[(key, value.into())])
    }

    /// Same for several keys of one section in a single write.
    pub fn update_many(
        path: &Path,
        section: &str,
        pairs: &[(&str, toml::Value)],
    ) -> Result<(), String> {
        Self::locked(path, || Self::update_locked(path, section, pairs))
    }

    /// The whole file at once, as an import does.
    pub fn replace(path: &Path, text: &str) -> Result<(), String> {
        Self::locked(path, || write_beside(path, text))
    }

    /// Two processes writing the config at once would lose one of the changes.
    fn locked(path: &Path, work: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let lock = path.with_extension("toml.lock");
        let stale = |l: &Path| {
            std::fs::metadata(l)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() > 10))
        };
        let mut tries = 0;
        while let Err(e) = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
        {
            tries += 1;
            // Windows says «denied» while the old lock is being deleted.
            let busy = match e.kind() {
                std::io::ErrorKind::AlreadyExists => true,
                std::io::ErrorKind::PermissionDenied => tries <= 5,
                _ => false,
            };
            if !busy {
                return Err(format!("{}: {e}", lock.display()));
            }
            if stale(&lock) && std::fs::remove_file(&lock).is_ok() {
                continue;
            }
            if tries > 40 {
                return Err(format!("{}: config busy", path.display()));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let res = work();
        let _ = std::fs::remove_file(&lock);
        res
    }

    fn update_locked(
        path: &Path,
        section: &str,
        pairs: &[(&str, toml::Value)],
    ) -> Result<(), String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut text = match check(path, &bytes) {
            Ok((text, _)) => text.to_string(),
            Err(e) => recover(path, &bytes, &e)?.0,
        };
        for (key, value) in pairs {
            text = set_value(&text, section, key, value.clone());
        }
        toml::from_str::<toml::Table>(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        if let Some((key, _)) = pairs.iter().find(|(k, v)| !accepts(section, k, v)) {
            return Err(format!(
                "{}: [{section}] {key}: invalid value",
                path.display()
            ));
        }
        write_beside(path, &text)
    }
}

/// One value of a wrong type or from a newer version falls back alone, not the whole file.
fn parse(text: &str) -> Result<Config, toml::de::Error> {
    let table: toml::Table = toml::from_str(text)?;
    let whole = toml::Value::Table(table.clone()).try_into::<Config>();
    whole.or_else(|_| {
        let mut good = toml::Table::new();
        for (name, section) in &table {
            let Some(section) = section.as_table() else {
                continue;
            };
            let keys: toml::Table = section
                .iter()
                .filter(|(key, value)| accepts(name, key, value))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            good.insert(name.clone(), toml::Value::Table(keys));
        }
        toml::Value::Table(good).try_into()
    })
}

fn accepts(section: &str, key: &str, value: &toml::Value) -> bool {
    let one = toml::Table::from_iter([(key.to_string(), value.clone())]);
    let all = toml::Table::from_iter([(section.to_string(), toml::Value::Table(one))]);
    toml::Value::Table(all).try_into::<Config>().is_ok()
}

fn check<'a>(path: &Path, bytes: &'a [u8]) -> Result<(&'a str, Config), String> {
    let fail = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let text = std::str::from_utf8(bytes).map_err(|e| fail(&e))?;
    // Empty after a power loss; without a copy it is just a file with no settings.
    if text.trim().is_empty() && path.with_extension("toml.bak").exists() {
        return Err(fail(&t("файл пуст")));
    }
    parse(text).map(|cfg| (text, cfg)).map_err(|e| fail(&e))
}

/// The text and settings to go on with instead of a broken file.
fn recover(path: &Path, bytes: &[u8], error: &str) -> Result<(String, Config), String> {
    let good = std::fs::read_to_string(path.with_extension("toml.bak"))
        .ok()
        .filter(|text| !text.trim().is_empty())
        .and_then(|text| parse(&text).ok().map(|cfg| (text, cfg)));
    let broken = path.with_extension("toml.broken");
    // The same broken file is kept and reported once.
    if std::fs::read(&broken).ok().as_deref() != Some(bytes) {
        put(&broken, bytes)?;
        let args: &[(&str, &dyn std::fmt::Display)] = &[("e", &error)];
        let message = if good.is_some() {
            tf(
                "config.toml повреждён, взята последняя рабочая копия. Повреждённый файл сохранён как config.toml.broken.\n{e}",
                args,
            )
        } else {
            tf(
                "config.toml повреждён, используются настройки по умолчанию. Повреждённый файл сохранён как config.toml.broken.\n{e}",
                args,
            )
        };
        if let Ok(mut notice) = NOTICE.lock() {
            *notice = Some(message);
        }
    }
    Ok(good.unwrap_or_else(|| (TEMPLATE.to_string(), Config::default())))
}

/// The previous file, if it was good, stays as `.bak`.
fn write_beside(path: &Path, text: &str) -> Result<(), String> {
    if let Ok(old) = std::fs::read_to_string(path)
        && !old.trim().is_empty()
        && parse(&old).is_ok()
    {
        put(&path.with_extension("toml.bak"), old.as_bytes())?;
    }
    put(path, text.as_bytes())
}

/// Written beside, flushed and renamed over, so the file is never half written.
fn put(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut part = path.as_os_str().to_owned();
    part.push(format!(".{}.part", std::process::id()));
    let part = std::path::PathBuf::from(part);
    std::fs::File::create(&part)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            f.sync_all()
        })
        .and_then(|()| swap(&part, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&part);
            format!("{}: {e}", path.display())
        })
}

/// An antivirus or a cloud folder may hold the file for a moment: a choice is not lost over it.
fn swap(from: &Path, to: &Path) -> std::io::Result<()> {
    for _ in 0..20 {
        if std::fs::rename(from, to).is_ok() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::fs::rename(from, to)
}

/// Replaces `key` inside `[section]`, or adds the key or the section when missing.
fn set_value(text: &str, section: &str, key: &str, value: toml::Value) -> String {
    let line = format!("{key} = {value}");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let header = format!("[{section}]");
    let bare = |l: &str| l.split('#').next().unwrap_or("").trim().to_string();
    let Some(start) = lines.iter().position(|l| bare(l) == header) else {
        lines.extend([String::new(), header, line]);
        return lines.join("\n") + "\n";
    };
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .map_or(lines.len(), |i| start + 1 + i);
    let found = lines[start + 1..end].iter().position(|l| {
        l.trim_start()
            .strip_prefix(key)
            .is_some_and(|rest| rest.trim_start().starts_with('='))
    });
    match found {
        Some(i) => lines[start + 1 + i] = line,
        None => {
            let last = lines[..end]
                .iter()
                .rposition(|l| !l.trim().is_empty())
                .unwrap_or(start);
            lines.insert(last + 1, line);
        }
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("snapling-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("config.toml")
    }

    #[test]
    fn two_windows_keep_each_others_looks() {
        let dir = std::env::temp_dir().join(format!("snapling-looks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let began = Config::load_or_create(&path).unwrap().draw;
        let (mut one, mut two) = (began.style(), began.style());
        one.looks[6].color = [1, 2, 3];
        two.looks[0].size = 9.0;
        began.store(&path, one).unwrap();
        began.store(&path, two).unwrap();
        let looks = Config::load_or_create(&path).unwrap().draw.style().looks;
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((looks[6].color, looks[0].size), ([1, 2, 3], 9.0));
    }

    #[test]
    fn creates_defaults_then_reads_them() {
        let p = tmp("create");
        assert_eq!(Config::load_or_create(&p).unwrap(), Config::default());
        assert_eq!(Config::load_or_create(&p).unwrap(), Config::default());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn import_refuses_foreign_toml() {
        assert!(Config::import("[package]\nname = \"x\"").is_err());
        assert!(Config::import("").is_err());
        assert!(Config::import("[ui]\nfoo = 1").is_err());
        assert!(Config::import("[record]\nfps = 30").is_ok());
        assert!(Config::import(TEMPLATE).is_ok());
    }

    #[test]
    fn partial_file_keeps_defaults() {
        let p = tmp("partial");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "").unwrap();
        assert_eq!(Config::load_or_create(&p).unwrap(), Config::default());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    fn files(name: &str, text: &str, bak: Option<&str>) -> std::path::PathBuf {
        let p = tmp(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        if let Some(bak) = bak {
            std::fs::write(p.with_extension("toml.bak"), bak).unwrap();
        }
        p
    }

    /// A broken file is left alone until `update`, which keeps a copy of it.
    fn survives_broken(name: &str, text: &str, bak: Option<&str>, fps: u32) {
        let p = files(name, text, bak);
        assert!(Config::reload(&p).is_err());
        assert_eq!(Config::load_or_create(&p).unwrap().record.fps, fps);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
        Config::update(&p, "record", "format", "mp4").unwrap();
        let cfg = Config::reload(&p).unwrap();
        assert_eq!(
            (cfg.record.fps, cfg.record.format),
            (fps, RecordFormat::Mp4)
        );
        let broken = std::fs::read_to_string(p.with_extension("toml.broken")).unwrap();
        assert_eq!(broken, text);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn garbage_file_takes_the_backup() {
        survives_broken("bak", "hotkeys = [\0", Some("[record]\nfps = 30"), 30);
    }

    #[test]
    fn garbage_file_without_backup_gives_defaults() {
        survives_broken("nobak", "hotkeys = [", None, 15);
    }

    #[test]
    fn empty_file_takes_the_backup() {
        survives_broken("empty", "", Some("[record]\nfps = 30"), 30);
    }

    #[test]
    fn the_first_good_load_leaves_a_backup() {
        let p = files("firstbak", "[record]\nfps = 30", None);
        Config::load_or_create(&p).unwrap();
        std::fs::write(&p, "hotkeys = [").unwrap();
        assert_eq!(Config::load_or_create(&p).unwrap().record.fps, 30);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn unknown_keys_are_ignored_and_kept() {
        let text = "[hotkeys]\ncapture_regoin = \"F1\"\n\n[future]\nx = 1\n";
        let p = files("unknown", text, None);
        assert_eq!(Config::load_or_create(&p).unwrap(), Config::default());
        Config::update(&p, "record", "fps", 30i64).unwrap();
        let new = std::fs::read_to_string(&p).unwrap();
        assert!(new.starts_with(text), "{new}");
        assert_eq!(
            std::fs::read_to_string(p.with_extension("toml.bak")).unwrap(),
            text
        );
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn one_bad_value_falls_back_alone() {
        let cfg = parse("[record]\nformat = \"avif\"\nfps = 30\n[ui]\ntheme = 5").unwrap();
        assert_eq!((cfg.record.format, cfg.record.fps), (RecordFormat::Gif, 30));
        assert_eq!(cfg.ui.theme, Ui::default().theme);
    }

    #[test]
    fn every_service_and_format_is_read_back() {
        let p = tmp("choices");
        Config::load_or_create(&p).unwrap();
        for o in Online::ALL {
            Config::update(&p, "translate", "online", o.key()).unwrap();
            assert_eq!(Config::load_or_create(&p).unwrap().translate.online, o);
        }
        Config::update(&p, "record", "format", "mp4").unwrap();
        let cfg = Config::load_or_create(&p).unwrap();
        assert_eq!(cfg.record.format, RecordFormat::Mp4);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[cfg(windows)]
    #[test]
    fn a_file_held_for_a_moment_is_still_written() {
        use std::os::windows::fs::OpenOptionsExt;
        let p = tmp("held");
        Config::load_or_create(&p).unwrap();
        // Reading and writing are shared, replacing is not.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&p)
            .unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(held);
        });
        Config::update(&p, "record", "format", "mp4").unwrap();
        t.join().unwrap();
        let cfg = Config::load_or_create(&p).unwrap();
        assert_eq!(cfg.record.format, RecordFormat::Mp4);
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn set_value_keeps_comments_and_quotes_paths() {
        let text = set_value(TEMPLATE, "save", "dir", r"E:\Photos".into());
        let text = set_value(&text, "sound", "volume", toml::Value::Integer(30));
        let text = set_value(&text, "capture", "copy", false.into());
        assert!(text.contains("# Формат: \"png\""));
        let cfg: Config = toml::from_str(&text).unwrap();
        assert_eq!(cfg.save.dir, r"E:\Photos");
        assert_eq!(cfg.sound.volume, 30);
        assert!(!cfg.capture.copy);
        assert!(cfg.sound.enabled);
    }

    #[test]
    fn set_value_adds_missing_key_and_section() {
        let v = toml::Value::Integer(5);
        let text = set_value("[sound]\n\n[privacy]\n", "sound", "volume", v);
        assert_eq!(text, "[sound]\nvolume = 5\n\n[privacy]\n");
        let text = set_value("[sound]\n", "ui", "theme", "dark".into());
        let cfg: Config = toml::from_str(&text).unwrap();
        assert_eq!(cfg.ui.theme, Theme::Dark);
    }

    #[test]
    fn set_value_skips_longer_key_with_same_prefix() {
        let v = toml::Value::Integer(3);
        let text = set_value("[a]\ncopy_all = 1\ncopy = 2\n", "a", "copy", v);
        assert_eq!(text, "[a]\ncopy_all = 1\ncopy = 3\n");
    }

    #[test]
    fn missing_keys_fall_back_to_defaults() {
        let cfg: Config = toml::from_str("[hotkeys]\ncapture_screen = \"\"").unwrap();
        assert_eq!(cfg.hotkeys.capture_screen, "");
        assert_eq!(cfg.hotkeys.capture_region, "PrintScreen");
    }
}
