//! No decoder on this system.

use crate::Picture;

pub fn works() -> bool {
    false
}

pub enum Decoder {}

impl Decoder {
    pub fn new(_: &[&[u8]], _: &[&[u8]], _: bool) -> Result<Self, String> {
        Err("no H.264 decoder on this system".into())
    }

    pub fn on_the_card(&self) -> bool {
        match *self {}
    }

    pub fn decode(&mut self, _: &[&[u8]]) -> Result<Picture, String> {
        match *self {}
    }
}
