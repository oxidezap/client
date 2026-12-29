//! Static domain-independent reference data (countries & dial codes).

pub mod countries;

pub use countries::{Country, WHATSAPP_COUNTRIES, default_country_for_language, full_phone_digits};
