//! Asset source: gpui-kit's component icons plus the Lucide icons CrabCord uses.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    AppIcons,
    [
        Inbox,
        Badge,
        Globe,
        Infinity,
        ArrowUp,
        ArrowDown,
        ArrowDownUp,
        AudioLines,
        PhoneCall,
        ScreenShare,
        Shapes,
        VideoOff,
        ChevronUp,
        FileUp,
        Gift,
        CircleCheck,
        ListChecks,
        Lock,
        MapPin,
        Store,
        ArrowLeft,
        ArrowRight,
        Info,
        Eye,
        EyeOff,
        FolderPlus,
        LayoutGrid,
        CircleUser,
        AtSign,
        User,
        Apple,
        Bike,
        Clock,
        Heart,
        Leaf,
        Lightbulb,
        Accessibility,
        Monitor,
        ExternalLink,
        Bell,
        BellOff,
        MessageSquareText,
        SquareCheckBig,
        Calendar,
        CircleQuestionMark,
        CirclePlus,
        Compass,
        Copy,
        Crown,
        Ellipsis,
        EllipsisVertical,
        File,
        Folder,
        Sparkles,
        MailOpen,
        Link,
        Flag,
        Gem,
        ShoppingBag,
        Trophy,
        Forward,
        Gamepad2,
        Hash,
        HeadphoneOff,
        Headphones,
        Image,
        Loader,
        LogOut,
        Maximize,
        Megaphone,
        MessageCircle,
        MessagesSquare,
        Mic,
        MicOff,
        Minimize,
        Paperclip,
        Phone,
        RotateCcw,
        PhoneOff,
        Pencil,
        Pin,
        Play,
        Plus,
        Reply,
        Rocket,
        Search,
        Send,
        Settings,
        Shield,
        ShieldAlert,
        ShieldCheck,
        FaceSlightlySmilingPlus,
        Trash,
        UserPlus,
        Users,
        Video,
        Volume2,
        VolumeX,
        X
    ]
);

/// Discord draws solid icons; these filled Material Symbols (Apache-2.0, see
/// `icons/filled/LICENSE`) are served at the paths of the Lucide outlines
/// they replace, so `Icon::new(IconName::…)` picks them up unchanged.
macro_rules! filled {
    ($name:literal) => {
        (
            concat!("icons/", $name, ".svg"),
            include_bytes!(concat!("../icons/filled/", $name, ".svg")) as &[u8],
        )
    };
}
const FILLED: &[(&str, &[u8])] = &[
    // Drawn for CrabCord rather than taken from Material Symbols.
    filled!("badge"),
    filled!("ban"),
    filled!("bell"),
    filled!("bookmark"),
    filled!("chart-bar"),
    filled!("circle-plus"),
    filled!("copy"),
    filled!("crown"),
    filled!("ellipsis"),
    filled!("external-link"),
    filled!("face-slightly-smiling-plus"),
    filled!("file"),
    filled!("folder"),
    filled!("forward"),
    filled!("gem"),
    filled!("gamepad-2"),
    filled!("headphone-off"),
    filled!("headphones"),
    filled!("image-play"),
    filled!("image"),
    filled!("inbox"),
    filled!("log-out"),
    filled!("megaphone"),
    filled!("message-circle"),
    filled!("messages-square"),
    filled!("mic"),
    filled!("mic-off"),
    filled!("paperclip"),
    filled!("music"),
    filled!("pause"),
    filled!("pencil"),
    filled!("phone"),
    filled!("phone-off"),
    filled!("pin"),
    filled!("play"),
    filled!("reply"),
    filled!("send"),
    filled!("settings"),
    filled!("shield-check"),
    filled!("smile"),
    filled!("sticker"),
    filled!("trash"),
    filled!("user-plus"),
    filled!("users"),
    filled!("video"),
    filled!("volume-2"),
    filled!("volume-x"),
];

/// Discord's emoji button: a filled face with no Lucide counterpart, served
/// from [`FILLED`] at this path.
pub const SMILE: &str = "icons/smile.svg";

/// The CrabCord glyph (the app icon without its tile), tinted like an icon.
pub const LOGO: &str = "icons/crabcord.svg";

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == LOGO {
            return Ok(Some(Cow::Borrowed(include_bytes!("../icons/crabcord.svg"))));
        }
        if let Some((_, bytes)) = FILLED.iter().find(|(filled, _)| *filled == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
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
