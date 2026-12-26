//! Linux implementations for shared shell views and application discovery.
pub mod apps;
pub mod files;
pub mod image;
pub mod util;
pub mod wallpaper;

pub use crate::records::{audio, media, net, notify, power, privacy, stats, wins};

pub mod tray {
    use crate::image::Pixels;
    use std::sync::Arc;

    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Icon {
        pub pin_key: String,
        pub tip: String,
        pub image: Option<Arc<Pixels>>,
        pub hidden: bool,
    }
    impl Icon {
        pub fn available(&self) -> bool {
            !self.hidden && self.image.is_some()
        }
    }
}
