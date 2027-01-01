//! The enums the tables store by name.

macro_rules! stored_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            /// The name as the column stores it.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

stored_enum!(LibraryType {
    Movie => "MOVIE", Show => "SHOW", Music => "MUSIC", Book => "BOOK", Podcast => "PODCAST",
    Comic => "COMIC", Game => "GAME", Photo => "PHOTO",
});

stored_enum!(SortingEnum { DateCreated => "DATE_CREATED", Name => "NAME", ReleaseYear => "RELEASE_YEAR" });

stored_enum!(SortingOrder { Descending => "DESCENDING", Ascending => "ASCENDING" });

stored_enum!(ReadingDirection { Ltr => "LTR", Rtl => "RTL" });

stored_enum!(
    /// What a saved view lists.
    FilterKind {
        Artist => "ARTIST", Album => "ALBUM", Track => "TRACK", Movie => "MOVIE", Show => "SHOW",
        Episode => "EPISODE",
    }
);

stored_enum!(RatingMediaType {
    Movie => "MOVIE", Show => "SHOW", Episode => "EPISODE", Album => "ALBUM", Track => "TRACK",
    Book => "BOOK", Podcast => "PODCAST", Game => "GAME",
});

stored_enum!(PlayQueueSourceType {
    Movie => "MOVIE", Show => "SHOW", Album => "ALBUM", Library => "LIBRARY", Book => "BOOK",
    Podcast => "PODCAST", Artist => "ARTIST", Filter => "FILTER", Playlist => "PLAYLIST",
});

stored_enum!(GamePlatform {
    Nes => "NES", Snes => "SNES", N64 => "N64", Gb => "GB", Gbc => "GBC", Gba => "GBA", Nds => "NDS",
    Psx => "PSX", Ps2 => "PS2", Gc => "GC", Wii => "WII", Ps3 => "PS3", Pc => "PC", Linux => "LINUX",
    Steam => "STEAM",
});

stored_enum!(GameForm {
    Rom => "ROM", Ps3Folder => "PS3_FOLDER", PcPortableZip => "PC_PORTABLE_ZIP",
    PcLinuxInstaller => "PC_LINUX_INSTALLER", PcLinuxPortable => "PC_LINUX_PORTABLE", Steam => "STEAM",
});

impl GameForm {
    /// The form a game of this platform has when only its folder is known yet.
    pub fn default_of(platform: GamePlatform) -> Self {
        match platform {
            GamePlatform::Ps3 => Self::Ps3Folder,
            GamePlatform::Steam => Self::Steam,
            GamePlatform::Pc => Self::PcPortableZip,
            GamePlatform::Linux => Self::PcLinuxPortable,
            _ => Self::Rom,
        }
    }
}

stored_enum!(
    /// What a watch status, a play queue item or a continue-watching entry is about.
    MediaType {
        Movie => "MOVIE", Episode => "EPISODE", Track => "TRACK", Chapter => "CHAPTER", Book => "BOOK",
        PodcastEpisode => "PODCAST_EPISODE", Comic => "COMIC", Game => "GAME",
    }
);

stored_enum!(DevicePlatform {
    Android => "ANDROID", AndroidTv => "ANDROID_TV", Ios => "IOS", Linux => "LINUX", Macos => "MACOS",
    Windows => "WINDOWS", Web => "WEB", Other => "OTHER",
});
