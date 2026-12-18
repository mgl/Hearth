//! Embedded assets: the component library's default icon bundle plus only the
//! Lucide icons this app uses (no runtime file access, minimal binary growth).

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

gpui_kit_assets::icon_assets!(
    AppIcons,
    [
        AtSign,
        AudioLines,
        ChevronDown,
        ChevronRight,
        Clock,
        Copy,
        Hash,
        HeadphoneOff,
        Headphones,
        Info,
        KeyRound,
        Lock,
        LogOut,
        MessageSquarePlus,
        Mic,
        MicOff,
        Phone,
        PhoneIncoming,
        PhoneOff,
        Plus,
        RefreshCw,
        SendHorizontal,
        Settings,
        ShieldCheck,
        Trash,
        UserMinus,
        UserPlus,
        Users,
        UsersRound,
        WifiOff,
        X
    ]
);

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = AppIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(AppIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
