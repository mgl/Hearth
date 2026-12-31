//! Embedded assets: the component library's default icon bundle plus only the
//! Lucide icons this app uses (no runtime file access, minimal binary growth).
//! The browser build embeds the same icons (the library's web default would
//! fetch them from a CDN). A page and Linux also get the UI fonts.

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

gpui_kit_assets::icon_assets!(
    AppIcons,
    [
        AppWindow,
        ArchiveRestore,
        ArrowDown,
        ArrowLeft,
        ArrowUp,
        AtSign,
        AudioLines,
        Bell,
        BellOff,
        Bold,
        Check,
        CheckCheck,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        CircleAlert,
        CircleUser,
        Clock,
        Copy,
        Crown,
        Download,
        EllipsisVertical,
        Eraser,
        ExternalLink,
        FaceSlightlySmilingPlus,
        FileImage,
        FileText,
        Film,
        Music,
        FolderOpen,
        Forward,
        Globe,
        Hash,
        HeadphoneOff,
        Headphones,
        Image,
        ImageOff,
        Info,
        KeyRound,
        Keyboard,
        Lightbulb,
        Link,
        ListFilter,
        Lock,
        LogOut,
        Mail,
        MailOpen,
        Maximize,
        MessageCircle,
        MessageSquare,
        MessageSquarePlus,
        Mic,
        MicOff,
        Minimize,
        Monitor,
        MonitorSmartphone,
        Paperclip,
        Pencil,
        Phone,
        PhoneIncoming,
        PhoneOff,
        Pin,
        PinOff,
        Play,
        QrCode,
        Plus,
        Quote,
        RefreshCw,
        Reply,
        ScreenShare,
        ScreenShareOff,
        Search,
        SendHorizontal,
        Server,
        Settings,
        ShieldCheck,
        SignalHigh,
        SignalLow,
        SignalMedium,
        Square,
        SunMoon,
        Tag,
        Trash,
        User,
        UserMinus,
        UserPlus,
        Users,
        UsersRound,
        Video,
        VideoOff,
        WifiOff,
        X,
        ZoomIn,
        ZoomOut,
    ]
);

#[cfg(target_arch = "wasm32")]
gpui_kit_assets::icon_assets!(
    ComponentIcons,
    [
        ALargeSmall,
        ArrowDown,
        ArrowLeft,
        ArrowRight,
        ArrowUp,
        Asterisk,
        Ban,
        Battery,
        BatteryCharging,
        BatteryFull,
        BatteryLow,
        BatteryMedium,
        BatteryWarning,
        Bell,
        BookOpen,
        Bot,
        Building2,
        Calendar,
        CaseSensitive,
        ChartPie,
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        ChevronUp,
        ChevronsUpDown,
        CircleAlert,
        CircleCheck,
        CircleUser,
        CircleX,
        Close,
        Copy,
        Cpu,
        Dash,
        Delete,
        Ellipsis,
        EllipsisVertical,
        ExternalLink,
        Eye,
        EyeOff,
        File,
        FileText,
        Folder,
        FolderClosed,
        FolderOpen,
        Frame,
        GalleryVerticalEnd,
        Github,
        Globe,
        HardDrive,
        Heart,
        HeartOff,
        Inbox,
        Info,
        Inspector,
        LayoutDashboard,
        Loader,
        LoaderCircle,
        Map,
        Maximize,
        MemoryStick,
        Menu,
        Mic,
        Minimize,
        Minus,
        Moon,
        Network,
        Palette,
        PanelBottom,
        PanelBottomOpen,
        PanelLeft,
        PanelLeftClose,
        PanelLeftOpen,
        PanelRight,
        PanelRightClose,
        PanelRightOpen,
        Pause,
        Play,
        QrCode,
        Plus,
        Redo,
        Redo2,
        RefreshCw,
        Replace,
        ResizeCorner,
        RotateCw,
        Search,
        Settings,
        Settings2,
        SortAscending,
        SortDescending,
        Square,
        SquareTerminal,
        Star,
        StarFill,
        StarOff,
        Sun,
        ThumbsDown,
        ThumbsUp,
        TriangleAlert,
        Undo,
        Undo2,
        User,
        WholeWord,
        WindowClose,
        WindowMaximize,
        WindowMinimize,
        WindowRestore,
    ]
);

/// Hearth's logo, in one color: for `svg`, which gives it that of the text.
pub const LOGO: &str = "hearth/logo.svg";

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == LOGO {
            return Ok(Some(Cow::Borrowed(include_bytes!("../icons/mark.svg"))));
        }
        if let Some(bytes) = AppIcons.load(path)? {
            return Ok(Some(bytes));
        }
        #[cfg(not(target_arch = "wasm32"))]
        return gpui_kit_assets::Assets.load(path);
        #[cfg(target_arch = "wasm32")]
        return ComponentIcons.load(path);
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        #[cfg(not(target_arch = "wasm32"))]
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        #[cfg(target_arch = "wasm32")]
        let mut paths = ComponentIcons.list(path)?;
        paths.extend(AppIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// Emojis in color, which not every Linux has, and a page never.
#[cfg(any(target_os = "linux", target_arch = "wasm32"))]
pub const EMOJI_FONT: &str = "Hearth Emoji";

/// Fonts the system may lack (SIL Open Font License, see assets/fonts). A page
/// has none, and a small Linux may have none of those GPUI falls back to: it
/// then panics. Noto Sans is one of them.
#[cfg(any(target_os = "linux", target_arch = "wasm32"))]
pub fn fonts() -> Vec<Cow<'static, [u8]>> {
    vec![
        // made by scripts/emoji-font.py
        Cow::Borrowed(include_bytes!("../assets/fonts/HearthEmoji.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/InterVariable.ttf").as_slice()),
        // made by scripts/semibold-font.py
        Cow::Borrowed(include_bytes!("../assets/fonts/InterSemiBold.ttf").as_slice()),
        // made by scripts/italic-font.py
        Cow::Borrowed(include_bytes!("../assets/fonts/InterItalic.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/NotoSans-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/FiraMono-Regular.ttf").as_slice()),
    ]
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// Whether one of the embedded fonts bears this name.
    fn embedded(family: &str) -> bool {
        // names are in UTF-16, big end first
        let name: Vec<u8> = family.encode_utf16().flat_map(u16::to_be_bytes).collect();
        fonts()
            .iter()
            .any(|font| font.windows(name.len()).any(|part| part == name))
    }

    #[test]
    fn no_font_of_the_system_is_needed() {
        for family in [
            EMOJI_FONT,
            crate::theme::SANS,
            crate::theme::MONO,
            // GPUI's own fallback
            "Noto Sans",
        ] {
            assert!(embedded(family), "{family}");
        }
        assert!(!embedded("Hearth Sans"));
    }
}
