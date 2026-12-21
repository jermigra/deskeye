//! Terminal pixel artwork, composed for the app tile and each tray pose.
//!
//! GTK, packaged themes, and SNI all use the same PNGs. Loading the tray pixels
//! needs neither a display nor an SVG loader on the background tray thread.

use std::{
    io::Cursor,
    sync::{LazyLock, Once},
};

use gtk4::{gdk, gio, glib};

pub(super) const APPLICATION_ID: &str = "io.github.jermigra.DeskEye";
const RESOURCE_PATH: &str = "/io/github/jermigra/DeskEye/icons";

#[derive(Clone, Copy, Debug)]
pub(super) enum Artwork {
    Application,
    Sitting,
    Standing,
    SittingAway,
    StandingAway,
}

macro_rules! pngs {
    ($suffix:literal) => {
        [
            include_bytes!(concat!(
                "../../assets/icons/hicolor/16x16/apps/io.github.jermigra.DeskEye",
                $suffix,
                ".png"
            ))
            .as_slice(),
            include_bytes!(concat!(
                "../../assets/icons/hicolor/22x22/apps/io.github.jermigra.DeskEye",
                $suffix,
                ".png"
            ))
            .as_slice(),
            include_bytes!(concat!(
                "../../assets/icons/hicolor/24x24/apps/io.github.jermigra.DeskEye",
                $suffix,
                ".png"
            ))
            .as_slice(),
            include_bytes!(concat!(
                "../../assets/icons/hicolor/32x32/apps/io.github.jermigra.DeskEye",
                $suffix,
                ".png"
            ))
            .as_slice(),
            include_bytes!(concat!(
                "../../assets/icons/hicolor/48x48/apps/io.github.jermigra.DeskEye",
                $suffix,
                ".png"
            ))
            .as_slice(),
        ]
    };
}

impl Artwork {
    pub(super) const ALL: [Self; 5] = [
        Self::Application,
        Self::Sitting,
        Self::Standing,
        Self::SittingAway,
        Self::StandingAway,
    ];

    pub(super) fn icon_name(self) -> &'static str {
        match self {
            Self::Application => APPLICATION_ID,
            Self::Sitting => "io.github.jermigra.DeskEye-sitting",
            Self::Standing => "io.github.jermigra.DeskEye-standing",
            Self::SittingAway => "io.github.jermigra.DeskEye-sitting-away",
            Self::StandingAway => "io.github.jermigra.DeskEye-standing-away",
        }
    }

    fn pngs(self) -> [&'static [u8]; 5] {
        match self {
            Self::Application => pngs!(""),
            Self::Sitting => pngs!("-sitting"),
            Self::Standing => pngs!("-standing"),
            Self::SittingAway => pngs!("-sitting-away"),
            Self::StandingAway => pngs!("-standing-away"),
        }
    }

    pub(super) fn pixmaps(self) -> Vec<ksni::Icon> {
        static PIXMAPS: LazyLock<[Vec<ksni::Icon>; 5]> = LazyLock::new(|| {
            Artwork::ALL.map(|artwork| artwork.pngs().into_iter().map(decode_png).collect())
        });
        PIXMAPS[self as usize]
            .iter()
            .map(|icon| ksni::Icon {
                width: icon.width,
                height: icon.height,
                data: icon.data.clone(),
            })
            .collect()
    }
}

fn decode_png(bytes: &'static [u8]) -> ksni::Icon {
    let image = gtk4::gdk_pixbuf::Pixbuf::from_read(Cursor::new(bytes))
        .expect("embedded icon is a valid PNG");
    let pixels = image.read_pixel_bytes();
    let channels = image.n_channels() as usize;
    let width = image.width() as usize;
    let height = image.height() as usize;
    let mut data = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let start = y * image.rowstride() as usize + x * channels;
            let rgb = &pixels.as_ref()[start..start + channels];
            // StatusNotifier uses straight-alpha ARGB in network byte order,
            // not the premultiplied, native-endian pixels used by Cairo.
            data.extend([
                if channels == 4 { rgb[3] } else { 255 },
                rgb[0],
                rgb[1],
                rgb[2],
            ]);
        }
    }
    ksni::Icon {
        width: image.width(),
        height: image.height(),
        data,
    }
}

pub(super) fn register(display: &gdk::Display) {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        let bytes = glib::Bytes::from_static(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/deskeye-icons.gresource"
        )));
        let resource = gio::Resource::from_data(&bytes).expect("embedded icon resource is valid");
        gio::resources_register(&resource);
        gtk4::Window::set_default_icon_name(APPLICATION_ID);
    });
    gtk4::IconTheme::for_display(display).add_resource_path(RESOURCE_PATH);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_native_size_keeps_transparency_crisp_pixels_and_terminal_palette() {
        for artwork in Artwork::ALL {
            if matches!(artwork, Artwork::Application) {
                continue; // The rounded launcher tile is antialiased, unlike tray poses.
            }
            let icons = artwork.pixmaps();
            assert_eq!(
                icons.iter().map(|icon| icon.width).collect::<Vec<_>>(),
                [16, 22, 24, 32, 48]
            );
            for icon in icons {
                assert_eq!(icon.width, icon.height);
                assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
                let pixels = icon.data.as_chunks::<4>().0;
                assert!(pixels.iter().any(|pixel| pixel[0] == 0));
                assert!(pixels.iter().all(|pixel| matches!(pixel[0], 0 | 255)));
                // Downsampling can omit a one-pixel highlight, but the desk
                // must retain one of the original wood shades in ARGB order.
                assert!(pixels.iter().any(|pixel| matches!(
                    *pixel,
                    [255, 225, 170, 111] | [255, 176, 113, 75] | [255, 117, 73, 62]
                )));
                assert_eq!(
                    pixels.contains(&[255, 58, 157, 151]),
                    !matches!(artwork, Artwork::SittingAway | Artwork::StandingAway)
                );
                assert_eq!(pixels[0][0], 0);
            }
        }
    }

    #[test]
    fn empty_desks_keep_position_and_chair_but_have_no_person_colors() {
        let human_colors = [
            [103, 65, 53],
            [173, 110, 68],
            [232, 173, 126],
            [58, 157, 151],
            [106, 203, 179],
            [42, 107, 119],
            [47, 59, 87],
            [72, 87, 120],
            [166, 178, 194],
        ];
        let lowered = Artwork::SittingAway.pixmaps();
        let raised = Artwork::StandingAway.pixmaps();
        for (lowered, raised) in lowered.iter().zip(&raised) {
            assert_ne!(lowered.data, raised.data);
            for icon in [lowered, raised] {
                for pixel in icon.data.as_chunks::<4>().0 {
                    if pixel[0] != 0 {
                        assert!(!human_colors.contains(&[pixel[1], pixel[2], pixel[3]]));
                    }
                }
            }
            // The TUI leaves an empty chair behind at a lowered desk.
            assert!(
                lowered
                    .data
                    .as_chunks::<4>()
                    .0
                    .contains(&[255, 88, 83, 141])
            );
            assert!(!raised.data.as_chunks::<4>().0.contains(&[255, 88, 83, 141]));
            let desktop_row = |icon: &ksni::Icon| {
                icon.data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .position(|pixel| {
                        pixel[0] != 0
                            && matches!(
                                [pixel[1], pixel[2], pixel[3]],
                                [225, 170, 111] | [176, 113, 75] | [117, 73, 62]
                            )
                    })
                    .unwrap()
                    / icon.width as usize
            };
            assert!(desktop_row(raised) < desktop_row(lowered));
        }
    }

    #[test]
    fn tray_art_uses_the_panel_height_without_excess_transparent_padding() {
        // Empty desks keep the same floor/desktop coordinates; they should not
        // be stretched taller to fill the space left by the missing person.
        for artwork in [Artwork::Standing, Artwork::Sitting] {
            for icon in artwork.pixmaps() {
                let width = icon.width as usize;
                let occupied_rows: Vec<_> = icon
                    .data
                    .as_chunks::<4>()
                    .0
                    .chunks(width)
                    .enumerate()
                    .filter(|(_, row)| row.iter().any(|pixel| pixel[0] != 0))
                    .map(|(y, _)| y)
                    .collect();
                let height = occupied_rows.last().unwrap() - occupied_rows[0] + 1;
                // The seated head remains lower, but neither pose should be
                // shrunk by the old three-row top/bottom padding.
                let percentage = if matches!(artwork, Artwork::Sitting) {
                    83
                } else {
                    90
                };
                assert!(
                    height + 1 >= (width * percentage).div_ceil(100),
                    "{artwork:?} fills only {height}/{} rows",
                    icon.height
                );
            }
        }
    }

    #[test]
    fn sitting_and_standing_have_different_silhouettes_at_every_panel_size() {
        let sitting = Artwork::Sitting.pixmaps();
        let standing = Artwork::Standing.pixmaps();
        for (seated, upright) in sitting.iter().zip(&standing) {
            assert_ne!(seated.data, upright.data);
            let mask = |icon: &ksni::Icon| {
                icon.data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| pixel[0] > 127)
                    .collect::<Vec<_>>()
            };
            assert_ne!(mask(seated), mask(upright));
            let head = |icon: &ksni::Icon| {
                icon.data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .position(|pixel| pixel[0] == 255 && pixel[1..] == [173, 110, 68])
                    .unwrap()
                    / icon.width as usize
            };
            assert!(head(seated) > head(upright));
        }
    }
}
