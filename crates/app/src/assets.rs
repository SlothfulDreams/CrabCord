//! Asset source: gpui-kit's component icons plus the Lucide icons CrabCord uses.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    AppIcons,
    [
        Inbox,
        ExternalLink,
        Bell,
        CirclePlus,
        Copy,
        Ellipsis,
        File,
        Folder,
        Forward,
        Hash,
        HeadphoneOff,
        Headphones,
        Image,
        LogOut,
        Megaphone,
        MessageCircle,
        MessagesSquare,
        Mic,
        MicOff,
        Paperclip,
        Phone,
        PhoneOff,
        Pencil,
        Pin,
        Play,
        Plus,
        Reply,
        Search,
        Send,
        Settings,
        ShieldCheck,
        FaceSlightlySmilingPlus,
        Trash,
        UserPlus,
        Users,
        Video,
        Volume2,
        X
    ]
);

/// The CrabCord glyph (the app icon without its tile), tinted like an icon.
pub const LOGO: &str = "icons/crabcord.svg";

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == LOGO {
            return Ok(Some(Cow::Borrowed(include_bytes!("../icons/crabcord.svg"))));
        }
        if let Some(bytes) = AppIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(AppIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
