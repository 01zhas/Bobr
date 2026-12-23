//! The map behind geometries: the Web Mercator tiles of a server which the user turned on.
//! A request tells that server which part of the world is looked at, so nothing is asked
//! before that.

use std::f64::consts::PI;
use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

/// Radius of the sphere of EPSG:3857, in metres.
const RADIUS: f64 = 6_378_137.;
/// Width and height of the world in metres of that projection.
const WORLD: f64 = 2. * PI * RADIUS;
/// The latitude at which the world is as high as it is wide.
const MAX_LATITUDE: f64 = 85.051_128_78;
const MAX_ZOOM: u32 = 19;
/// More tiles than this are not asked for one view.
const MAX_TILES: usize = 64;
const MAX_BYTES: u64 = 4 << 20;

/// A server of tiles: its name, the address of a tile and whom to credit for it.
pub const SOURCES: [(&str, &str, &str); 3] = [
    (
        "OpenStreetMap",
        "https://tile.openstreetmap.org/{z}/{x}/{y}.png",
        "© OpenStreetMap contributors",
    ),
    (
        "OpenTopoMap",
        "https://tile.opentopomap.org/{z}/{x}/{y}.png",
        "© OpenStreetMap contributors, SRTM | © OpenTopoMap (CC-BY-SA)",
    ),
    (
        "ArcGIS World Imagery",
        "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}",
        "Tiles © Esri",
    ),
];

/// Reads the bytes of an address.
pub type Fetch = Arc<dyn Fn(&str) -> Result<Vec<u8>, String> + Send + Sync>;

pub fn download(url: &str) -> Result<Vec<u8>, String> {
    use ureq::tls::{Certificate, RootCerts, TlsConfig};

    // the other provider of rustls would add a C library to the build for a public picture
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let provider = Arc::new(provider);
    // the certificates of the system, also those which a proxy of the user added
    let certificates = rustls_native_certs::load_native_certs().certs;
    let certificates = certificates
        .iter()
        .map(|c| Certificate::from_der(c.as_ref()).to_owned());
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(provider)
        .root_certs(RootCerts::from(certificates.collect::<Vec<_>>()))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .tls_config(tls)
        // the tile servers ask every program to say which one it is
        .user_agent("Bobr")
        .build()
        .into();
    let response = agent.get(url).call().map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// Longitude and latitude in degrees to metres of the projection.
pub fn mercator(p: [f64; 2]) -> [f64; 2] {
    let latitude = p[1].clamp(-MAX_LATITUDE, MAX_LATITUDE).to_radians();
    [
        RADIUS * p[0].to_radians(),
        RADIUS * (PI / 4. + latitude / 2.).tan().ln(),
    ]
}

pub fn degrees(p: [f64; 2]) -> [f64; 2] {
    [
        (p[0] / RADIUS).to_degrees(),
        (2. * (p[1] / RADIUS).exp().atan() - PI / 2.).to_degrees(),
    ]
}

/// A tile and the square of the drawing which it covers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tile {
    pub z: u32,
    pub x: u32,
    pub y: u32,
    pub left: f32,
    pub top: f32,
    pub side: f32,
}

impl Tile {
    pub fn url(&self, template: &str) -> String {
        template
            .replace("{z}", &self.z.to_string())
            .replace("{x}", &self.x.to_string())
            .replace("{y}", &self.y.to_string())
    }
}

/// The tiles under a drawing of `size` pixels whose middle is `center`, with `scale` pixels to
/// a metre: those of the zoom at which a tile is nearest to its own 256 pixels.
pub fn visible(center: [f64; 2], scale: f64, size: (f32, f32)) -> Vec<Tile> {
    let zoom = (WORLD * scale / 256.).log2().round();
    let zoom = zoom.clamp(0., f64::from(MAX_ZOOM)) as u32;
    let count = 1_u32 << zoom;
    let metres = WORLD / f64::from(count);
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    let index = |metres_from_corner: f64| {
        (metres_from_corner / metres)
            .floor()
            .clamp(0., f64::from(count - 1)) as u32
    };
    let across = |x: f64| index(center[0] + (x - w / 2.) / scale + WORLD / 2.);
    // tiles are numbered from the north
    let down = |y: f64| index(WORLD / 2. - (center[1] - (y - h / 2.) / scale));
    let mut tiles = Vec::new();
    for y in down(0.)..=down(h) {
        for x in across(0.)..=across(w) {
            if tiles.len() == MAX_TILES {
                return tiles;
            }
            tiles.push(Tile {
                z: zoom,
                x,
                y,
                left: (w / 2. + (f64::from(x) * metres - WORLD / 2. - center[0]) * scale) as f32,
                top: (h / 2. - (WORLD / 2. - f64::from(y) * metres - center[1]) * scale) as f32,
                side: (metres * scale) as f32,
            });
        }
    }
    tiles
}
