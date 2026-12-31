pub mod app;
pub mod apps;
pub mod drop;
pub mod gfx;
pub mod icons;
pub mod running;
pub mod shell;
pub mod store;
pub mod strip;
pub mod view;
pub mod worker;

pub type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
