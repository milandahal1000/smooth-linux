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
        /// Construct a display-only icon without native message routing.
        pub fn sample(pin_key: &str, tip: &str, image: std::sync::Arc<Pixels>) -> Self {
            Self { pin_key: pin_key.into(), tip: tip.into(), image: Some(image), ..Default::default() }
        }
        pub fn available(&self) -> bool {
            !self.hidden && self.image.is_some()
        }
    }
}
