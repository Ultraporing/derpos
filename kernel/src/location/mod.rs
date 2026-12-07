//! Auto localisation, only ever on demand (`location update`, Settings page): asks a web service where the public
//! address is and takes time zone, region, language and keyboard from the answer. Always HTTPS with a checked
//! certificate, no redirects, a small size limit; the answer is hostile input and only values that exist in our own
//! tables are used.

mod apply;
mod reply;

pub use apply::{Items, apply};
pub use reply::Place;

use crate::{net, web};
use alloc::format;
use alloc::string::String;

/// `[name@]host[:port]/path`; `name` is what the certificate must be for. The shell variable `LOCATION_URL`
/// replaces it (for tests); it cannot turn HTTPS off.
const SERVICE: &str = "ip-info.com/json_lite";
const LIMIT: usize = 4096;
pub const NOTICE: &str = "This asks ip-info.com, which sees your public IP address.";

fn target(text: &str) -> Result<(web::Url, String), String> {
    let text = text.strip_prefix("https://").unwrap_or(text);
    let (name, rest) = text.split_once('@').map_or((None, text), |(n, r)| (Some(n), r));
    let url = web::Url::parse(&format!("https://{rest}"))?;
    let address = url.host.clone();
    let host = name.map_or_else(|| url.host.clone(), String::from);
    Ok((web::Url { host, ..url }, address))
}

/// Asks the service. Blocks on the network: never call it on the desktop's thread.
pub fn lookup() -> Result<Place, String> {
    let service = crate::vars::variable_get("LOCATION_URL").unwrap_or_else(|| String::from(SERVICE));
    let (url, address) = target(&service)?;
    let ip = net::resolve(&address)?;
    let response = web::get(&url, ip, LIMIT)?;
    if response.status != 200 {
        return Err(format!("the service answered {}", response.status));
    }
    if response.body.len() > LIMIT {
        return Err(String::from("the answer is too big"));
    }
    reply::parse(&response.body).ok_or_else(|| String::from("the answer was not understood"))
}

pub fn selftest() -> bool {
    reply::selftest() && apply::selftest()
}
