//! Icons beyond GPUI Kit's default set, embedded on top of its `Assets`.

use std::borrow::Cow;

use gentle_core::provider_brand::Brand;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        Activity,
        CodeXml,
        FilePen,
        Save,
        Wrench,
        Shield,
        Sparkles,
        Flame,
        MessageSquare,
        Braces,
        FileCode,
        FileDiff,
        Files,
        Image,
        Lock,
        Package,
        Funnel,
        OctagonX,
        Columns2,
        Rows2,
        Rows3,
        GripHorizontal,
        Pencil,
        Bot,
        Brain,
        Command,
        Gauge,
        GitBranch,
        KeyRound,
        Layers,
        ListTodo,
        LogIn,
        LogOut,
        RefreshCw,
        RotateCcwClock,
        Settings,
        ShieldCheck,
        SquareTerminal,
        Trash,
        Unlink,
        Upload,
        Users,
        X,
        Zap,
        Paperclip,
        // The Command center.
        Radar,
        // Named by the code, one by one.
        BellOff,
        FileX,
        FolderClock,
        GitCompare,
        LayoutTemplate,
        MessageSquareText,
        // Configuration → Agent UI.
        Shapes,
        // Configuration → Water reminder.
        Droplets,
        // Configuration → Keyboard.
        Keyboard,
        // Architecture docs and the diagram renderer.
        BookOpen,
        FileText,
        NotebookPen,
        Workflow,
        Download,
        // File tree header and context menu.
        FilePlus,
        FolderPlus,
        FolderInput,
        ArrowUpRight,
        Terminal,
        CopyPlus,
        Scissors,
        ClipboardPaste,
        ChevronsDownUp,
        ChevronsUpDown,
        Diff,
        // Changes and Branches tabs.
        List,
        ListTree,
        Archive,
        Tag,
        Cloud,
        FolderGit,
        GitCommitHorizontal,
        // The Git pane: graph, pull, push, new branch, jump to HEAD, cherry-pick.
        GitGraph,
        ArrowDownToLine,
        ArrowUpFromLine,
        GitBranchPlus,
        LocateFixed,
        Cherry,
        // Profiles: routing models to agents.
        Route,
        // Effort levels (off, minimal, low; Lightbulb, Atom, Zap and Flame
        // are registered elsewhere).
        Moon,
        Feather,
        Leaf,
        // In-app browser panel.
        Maximize2,
        Minimize2,
        // Device cards and the instance tray.
        Smartphone,
        MonitorSmartphone,
        Power,
        // The music player.
        Music,
        SkipForward,
        Volume2,
        // Composer voice dictation: the recording stop glyph.
        CircleStop,
        Square,
        // The device panel.
        Apple,
        PanelRight,
        PictureInPicture2,
        // Configuration → Theme: share a theme, import one from a link.
        Share2,
        Link,
        // Generative UI diagrams: node kinds and the toolbar.
        Server,
        Database,
        Monitor,
        SquareFunction,
        StickyNote,
        ZoomIn,
        ZoomOut,
        Scan,
        Send,
        // Generative UI diagrams: groups, box selection and the lock.
        Group,
        Ungroup,
        SquareDashed,
        LockOpen,
        // Generative UI panels: tables, forms, checklists, kanban, charts.
        Table,
        ClipboardList,
        ListChecks,
        CheckCheck,
        SquareKanban,
        ChartColumn,
        GripVertical,
        Circle,
        ListIndentIncrease,
        ListIndentDecrease,
        ArrowUpDown,
        // Generative UI canvas kinds: sequence, state machine, timeline.
        ArrowLeftRight,
        CircleDot,
        ChartGantt,
        Flag,
        // The session's spend beside the send.
        DollarSign,
        // A diff pane's wrap toggle.
        TextWrap,
        // Pinned tabs and pinned generative UI surfaces.
        Pin,
        PinOff,
        // Canvas tabs: tools and the style panel.
        MousePointer2,
        Lasso,
        Hand,
        Pen,
        Highlighter,
        Eraser,
        WandSparkles,
        MoveUpRight,
        Slash,
        Type,
        PenTool,
        Signature,
        Spline,
        Hash,
        // Workspace badges (`workspaces::BadgeIcon`).
        Rocket,
        Gem,
        Crown,
        Coffee,
        Gamepad2,
        FlaskConical,
        Atom,
        Bug,
        Puzzle,
        Cat,
        // A workspace row's fold and +: see `workspace_row_icons_are_in_the_binary`.
        ChevronDown,
        ChevronRight,
        Plus
    ]
);

// The icons a diagram element may name (`gentle_core::genui::style::ICONS`,
// kept in step: `genui::look::icon` finds them by path).
gpui_kit::assets::icon_assets!(
    DiagramIcons,
    [
        Activity,
        Archive,
        BookOpen,
        Bot,
        Box,
        Boxes,
        Brain,
        Bug,
        Building,
        Cable,
        Calendar,
        ChartColumn,
        CircleCheck,
        CircleX,
        Clock,
        Cloud,
        CloudCog,
        CloudDownload,
        CloudUpload,
        Code,
        Container,
        Cookie,
        Cpu,
        CreditCard,
        Database,
        DatabaseZap,
        Download,
        Eye,
        File,
        FileText,
        FingerprintPattern,
        Flag,
        Folder,
        Gauge,
        GitBranch,
        GitMerge,
        GitPullRequest,
        Globe,
        GraduationCap,
        Hammer,
        HardDrive,
        Heart,
        Hourglass,
        Image,
        Inbox,
        KeyRound,
        Laptop,
        Layers,
        Lightbulb,
        ListTodo,
        Lock,
        LogIn,
        LogOut,
        Mail,
        MapPin,
        MemoryStick,
        Merge,
        MessageSquare,
        Monitor,
        Network,
        Package,
        Pause,
        Play,
        Plug,
        Puzzle,
        Radio,
        Receipt,
        RefreshCw,
        Repeat,
        Rocket,
        Router,
        Satellite,
        Scale,
        ScanFace,
        Search,
        Send,
        Server,
        ServerCog,
        Settings,
        Shield,
        ShieldCheck,
        ShoppingCart,
        Smartphone,
        Sparkles,
        Split,
        SquareFunction,
        Star,
        Store,
        Table,
        Terminal,
        Timer,
        Trash,
        TriangleAlert,
        Truck,
        Unplug,
        Upload,
        User,
        Users,
        Wallet,
        Warehouse,
        Webhook,
        Wifi,
        Workflow,
        Wrench,
        Zap
    ]
);

/// The providers' and model makers' marks (`assets/providers`, from
/// LobeHub's icons, MIT): one per [`Brand`], in color where the mark has
/// one; a mono mark takes the text color.
macro_rules! provider_icons {
    ($($brand:ident => $file:literal, $color:literal;)*) => {
        const PROVIDER_FILES: &[(&str, &[u8])] = &[$((
            concat!("providers/", $file, ".svg"),
            include_bytes!(concat!("../../assets/providers/", $file, ".svg")),
        ),)*];

        /// The asset path of `brand`'s mark, and whether it is in color.
        pub fn provider_icon(brand: Brand) -> (&'static str, bool) {
            match brand {
                $(Brand::$brand => (concat!("providers/", $file, ".svg"), $color),)*
            }
        }
    };
}

provider_icons! {
    Anthropic => "claude-color", true;
    OpenAi => "openai", false;
    Gemini => "gemini-color", true;
    Vertex => "vertexai-color", true;
    Bedrock => "bedrock-color", true;
    Azure => "azure-color", true;
    Nvidia => "nvidia-color", true;
    DeepSeek => "deepseek-color", true;
    Copilot => "githubcopilot", false;
    Xai => "xai", false;
    Groq => "groq", false;
    Cerebras => "cerebras-color", true;
    OpenRouter => "openrouter", false;
    Vercel => "vercel", false;
    Zai => "zai", false;
    Mistral => "mistral-color", true;
    MiniMax => "minimax-color", true;
    Kimi => "kimi", false;
    HuggingFace => "huggingface-color", true;
    Fireworks => "fireworks", false;
    Together => "together-color", true;
    Baseten => "baseten", false;
    OpenCode => "opencode", false;
    Meta => "meta-color", true;
    Cloudflare => "cloudflare-color", true;
    Qwen => "qwen-color", true;
    Xiaomi => "xiaomimimo", false;
    Ling => "ling-color", true;
}

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        if let Some(bytes) = DiagramIcons.load(path)? {
            return Ok(Some(bytes));
        }
        if let Some((_, bytes)) = PROVIDER_FILES.iter().find(|(file, _)| *file == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.extend(DiagramIcons.list(path)?);
        paths.extend(
            PROVIDER_FILES
                .iter()
                .filter(|(file, _)| file.starts_with(path))
                .map(|(file, _)| SharedString::from(*file)),
        );
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::AssetSource;

    /// Every glyph the composer's voice states render must be embedded: a
    /// name outside the asset sets compiles but paints an empty button.
    #[test]
    fn voice_state_icons_are_embedded() {
        for path in [
            "icons/mic.svg",
            "icons/circle-stop.svg",
            "icons/loader-circle.svg",
            "icons/download.svg",
            "icons/check.svg",
        ] {
            let bytes = AppAssets
                .load(path)
                .unwrap_or_else(|error| panic!("{path} is not embedded: {error}"));
            assert!(
                bytes.is_some(),
                "{path} must be embedded for the voice states"
            );
        }
    }

    /// GPUI Kit's own set is read from the crate's folder in a debug build,
    /// so a user who can't read it (another account, another computer) sees
    /// none of it. A workspace row's fold and + are in the binary.
    #[test]
    fn workspace_row_icons_are_in_the_binary() {
        use gpui_kit::assets::IconName;
        for icon in [
            IconName::ChevronDown,
            IconName::ChevronRight,
            IconName::Plus,
        ] {
            let path = icon.path();
            assert!(
                matches!(AppAssets.load(&path), Ok(Some(Cow::Borrowed(_)))),
                "{path} is read from disk"
            );
        }
    }

    #[test]
    fn minimal_view_icon_is_bundled() {
        let path = gpui_kit::assets::IconName::Rows3.path();
        assert!(AppAssets.load(&path).is_ok_and(|svg| svg.is_some()));
    }

    #[test]
    fn review_accept_all_icon_is_bundled() {
        let path = gpui_kit::assets::IconName::CheckCheck.path();
        let svg = AppAssets
            .load(&path)
            .unwrap()
            .expect("Accept all icon is bundled");
        assert!(std::str::from_utf8(&svg).unwrap().contains("<svg"));
    }

    #[test]
    fn agent_ui_shapes_icon_is_bundled() {
        let path = gpui_kit::assets::IconName::Shapes.path();
        let svg = AppAssets
            .load(&path)
            .unwrap()
            .expect("Agent UI icon is bundled");
        assert!(std::str::from_utf8(&svg).unwrap().contains("<svg"));
    }

    /// Every icon the code names is embedded: one that isn't compiles and
    /// paints an empty button.
    #[test]
    fn every_icon_the_code_names_is_embedded() {
        fn sources(folder: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                let path = entry.path();
                match path.is_dir() {
                    true => sources(&path, found),
                    false if path.extension().is_some_and(|it| it == "rs") => found.push(path),
                    false => {}
                }
            }
        }
        let mut files = Vec::new();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        sources(&root.join("src"), &mut files);
        let named = regex::Regex::new(r"\bIconName::([A-Z][A-Za-z0-9]*)\b").unwrap();
        let mut missing = std::collections::BTreeSet::new();
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            for name in named.captures_iter(&text) {
                // The list of them all.
                if &name[1] == "ALL" {
                    continue;
                }
                let mut path = String::new();
                let mut last = '-';
                for letter in name[1].chars() {
                    let digit = letter.is_ascii_digit() && !last.is_ascii_digit();
                    if (letter.is_uppercase() || digit) && !path.is_empty() {
                        path.push('-');
                    }
                    path.extend(letter.to_lowercase());
                    last = letter;
                }
                let path = format!("icons/{path}.svg");
                if !matches!(AppAssets.load(&path), Ok(Some(_))) {
                    missing.insert(format!("{} ({path})", &name[1]));
                }
            }
        }
        assert!(missing.is_empty(), "{missing:#?}");
    }
}
