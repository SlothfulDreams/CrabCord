//! Asset source: gpui-kit's component icons plus the Lucide icons CrabCord uses.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    AppIcons,
    [
        AtSign,
        ExternalLink,
        Bell,
        CirclePlus,
        Copy,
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

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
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
