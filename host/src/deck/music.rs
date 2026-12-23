//! What plays, whichever program plays it.

use std::sync::Arc;

use serde_json::Value;

use super::source::{
    no_answer, say, Do, Face, Group, Look, Now, Offer, Part, Picture, Press, Source, Words,
};

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Playing {
    pub title: String,
    pub artist: String,
    pub plays: bool,
    pub cover: Option<Arc<Picture>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    PlayOrPause,
    Next,
    Back,
}

pub(crate) trait Player {
    /// None when no program has anything to play.
    fn playing(&mut self) -> Option<Playing>;
    /// Whether the program did it. None when it doesn't answer.
    fn order(&mut self, order: Order) -> Option<bool>;
}

pub(crate) struct Music<P> {
    player: P,
    playing: Option<Playing>,
}

impl<P: Player> Music<P> {
    pub fn new(player: P) -> Self {
        Self {
            player,
            playing: None,
        }
    }
}

fn action(what: &str) -> Do {
    Do::new("music", what, Value::Null)
}

impl<P: Player> Source for Music<P> {
    fn refresh(&mut self) {
        self.playing = self.player.playing();
    }

    fn offers(&mut self) -> Vec<Group> {
        let offers = ["player", "play", "next", "back"].map(|what| {
            let what = action(what);
            Offer {
                face: self.face(&what),
                what,
            }
        });
        vec![Group {
            id: "music",
            name: say("Music"),
            offers: offers.into(),
            searching: false,
            note: None,
        }]
    }

    fn first(&mut self) -> Vec<Do> {
        vec![action("player")]
    }

    fn face(&mut self, what: &Do) -> Face {
        let state = match &self.playing {
            None => Now::new(Look::Plain, say("Nothing is playing")),
            Some(playing) if playing.plays => Now::new(Look::On, say("Playing")),
            Some(_) => Now::new(Look::Plain, say("Paused")),
        };
        match what.what.as_str() {
            "player" => {
                let named = |text: &str| (!text.is_empty()).then(|| Words::Name(text.into()));
                let playing = self.playing.clone().unwrap_or_default();
                let title = named(&playing.title);
                Face {
                    now: Now {
                        // Without a title nobody needs to know who it is by.
                        more: title.as_ref().and_then(|_| named(&playing.artist)),
                        says: title.or(state.says),
                        picture: playing.cover,
                        ..state
                    },
                    ..Face::new("music", say("Music"))
                }
            }
            "play" => Face {
                now: state,
                ..Face::new("play", say("Play or pause"))
            },
            "next" => Face::new("next", say("Next title")),
            "back" => Face::new("back", say("Previous title")),
            _ => super::unknown_face(),
        }
    }

    fn press(&mut self, what: &Do, press: &Press) -> Result<(), Words> {
        let order = match (what.what.as_str(), press.part) {
            ("player", Part::Back) | ("back", _) => Order::Back,
            ("player", Part::Next) | ("next", _) => Order::Next,
            ("player" | "play", _) => Order::PlayOrPause,
            _ => return Err(super::unknown()),
        };
        let done = self.player.order(order).ok_or_else(no_answer)?;
        done.then_some(())
            .ok_or_else(|| say("The program that plays didn't do it."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        playing: Option<Playing>,
        orders: Vec<Order>,
        hangs: bool,
    }

    impl Player for Fake {
        fn playing(&mut self) -> Option<Playing> {
            self.playing.clone()
        }
        fn order(&mut self, order: Order) -> Option<bool> {
            self.orders.push(order);
            (!self.hangs).then_some(true)
        }
    }

    #[test]
    fn it_shows_the_title_and_who_plays_it() {
        let mut music = Music::new(Fake::default());
        let says = |music: &mut Music<Fake>| {
            music.refresh();
            music.face(&action("player")).now
        };
        assert_eq!(says(&mut music).says, Some(say("Nothing is playing")));
        let mut playing = Playing {
            title: "Weird Fishes".into(),
            artist: "Radiohead".into(),
            plays: true,
            cover: Some(Picture::new(vec![1])),
        };
        music.player.playing = Some(playing.clone());
        let now = says(&mut music);
        assert_eq!(now.says, Some(Words::Name("Weird Fishes".into())));
        assert_eq!(now.more, Some(Words::Name("Radiohead".into())));
        assert_eq!((now.look, now.picture), (Look::On, playing.cover));
        // A video in a browser often has no more than a state.
        playing = Playing::default();
        music.player.playing = Some(playing);
        assert_eq!(says(&mut music).says, Some(say("Paused")));
    }

    #[test]
    fn every_part_gives_its_order() {
        let mut music = Music::new(Fake::default());
        for (what, part) in [
            ("player", Part::Back),
            ("player", Part::Middle),
            ("player", Part::Next),
            ("next", Part::Middle),
        ] {
            music.press(&action(what), &Press::on(part)).unwrap();
        }
        use Order::{Back, Next, PlayOrPause};
        assert_eq!(music.player.orders, [Back, PlayOrPause, Next, Next]);
        assert!(music
            .press(&action("shuffle"), &Press::on(Part::Middle))
            .is_err());
        // It may have done it, so nothing else is said.
        music.player.hangs = true;
        let next = music.press(&action("next"), &Press::on(Part::Middle));
        assert_eq!(next, Err(no_answer()));
    }
}
