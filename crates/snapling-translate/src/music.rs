//! Background music of the studio: a shelf of CC0 tunes from the Internet Archive, fetched only
//! after a press and checked against pinned SHA-256.

use crate::{Progress, fetch_file};
use snapling_core::i18n::{n, tf};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    Calm,
    Bright,
    Lofi,
    Film,
    Game,
}

impl Mood {
    pub const ALL: [Mood; 5] = [Mood::Calm, Mood::Bright, Mood::Lofi, Mood::Film, Mood::Game];

    /// Key of the translation.
    pub fn title(self) -> &'static str {
        match self {
            Mood::Calm => n("Спокойная"),
            Mood::Bright => n("Бодрая"),
            Mood::Lofi => n("Лоу-фай"),
            Mood::Film => n("Кино"),
            Mood::Game => n("Игровая"),
        }
    }
}

pub struct Tune {
    /// Name on disk.
    pub file: &'static str,
    pub title: &'static str,
    pub author: &'static str,
    pub mood: Mood,
    pub seconds: f64,
    /// Volume at which it lies under a voice, dB: the tunes are not equally loud.
    pub db: f32,
    pub bytes: u64,
    sha256: &'static str,
    url: &'static str,
    /// Loudness over its length, a digit for each part.
    pub wave: &'static str,
}

/// Size of the whole download.
pub fn bytes() -> u64 {
    TUNES.iter().map(|t| t.bytes).sum()
}

/// Called only after the user agreed. A tune that is gone from the archive does not stop the rest.
pub fn download(dir: &Path, proxies: &[String], progress: &Progress) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    progress.plan(TUNES.len());
    let mut failed = Vec::new();
    for tune in TUNES {
        let got = fetch_file(
            tune.url,
            &dir.join(tune.file),
            tune.sha256,
            proxies,
            progress,
        );
        if let Err(e) = got {
            failed.push(e);
            // Nothing goes through: no connection, no space or cancelled.
            if progress.is_cancelled() || failed.len() == 3 {
                break;
            }
        }
    }
    match failed.pop() {
        None => Ok(()),
        Some(e) => Err(tf("Скачаны не все мелодии: {e}", &[("e", &e)])),
    }
}

#[rustfmt::skip]
pub const TUNES: &[Tune] = &[
    Tune {
        file: "peaceful.mp3",
        title: "Peaceful",
        author: "Ondrosik",
        mood: Mood::Calm,
        seconds: 121.8,
        db: -11.0,
        bytes: 2933724,
        sha256: "6d488500b594634b60a311d4344f7cecfaa2e2ce44d8b40825b0404ebd7d1dd2",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/Peaceful.mp3",
        wave: "566977767776867676687767698777867887777876867561",
    },
    Tune {
        file: "sunday-evening.mp3",
        title: "Sunday Evening",
        author: "Ondrosik",
        mood: Mood::Calm,
        seconds: 67.2,
        db: -9.0,
        bytes: 1624613,
        sha256: "5ef2c2f81997aeb1239e42e78a7c3da97c44abf9865618c1815e3a72490c515e",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/sunday%20evening.mp3",
        wave: "364544355647549564565311355555457467896866774200",
    },
    Tune {
        file: "whispered.mp3",
        title: "Whispered",
        author: "Ondrosik",
        mood: Mood::Calm,
        seconds: 150.0,
        db: -4.0,
        bytes: 2857710,
        sha256: "c89e0adaab4a5f123d52601b60931ac41d890634cb2d1c12213572488cfa4009",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/Whispered.mp3",
        wave: "133223331322331355366743544631443549328637511100",
    },
    Tune {
        file: "crystal-snowflakes.mp3",
        title: "Crystal Snowflakes",
        author: "Ondrosik",
        mood: Mood::Calm,
        seconds: 131.3,
        db: -10.0,
        bytes: 3099524,
        sha256: "0a1fd336338435fcd858450d23f72476a4cb60b0a12b0a765e9c64d59bd199a6",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/Crystal%20Snowflakes.mp3",
        wave: "678875777877978787887887788777788888888887979781",
    },
    Tune {
        file: "resting-time.mp3",
        title: "Resting Time",
        author: "Loyalty Freak Music",
        mood: Mood::Calm,
        seconds: 210.0,
        db: -15.0,
        bytes: 4706376,
        sha256: "69a9cab43a9d6356b34b6863c4d941ec6dc8407e1e57aa0428f034475275cbd6",
        url: "https://archive.org/download/LoyaltyFreakMusic-GAMEJAMVOL1/Loyalty%20Freak%20Music%20-%20GAME%20JAM%20VOL1%20%21%21%21%20-%2001%20Resting%20time.mp3",
        wave: "989889998989999898989899999998999898799998989895",
    },
    Tune {
        file: "fresh-start.mp3",
        title: "Fresh Start",
        author: "Ondrosik",
        mood: Mood::Bright,
        seconds: 119.6,
        db: -11.0,
        bytes: 2697427,
        sha256: "1556db5af7e43e11649f9eac6ef1cc90d8b01b3c4124fdf5212d9a49f962a0bf",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/Fresh%20start.mp3",
        wave: "556658879889998888998887788888887887877875665400",
    },
    Tune {
        file: "sunlit-groove.mp3",
        title: "Sunlit Groove",
        author: "Ondrosik",
        mood: Mood::Bright,
        seconds: 113.8,
        db: -12.0,
        bytes: 2671594,
        sha256: "4d25f89e373b6adb887ff0259511cb40111514c0f99e28124f472ad421d4f84a",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/Sunlit%20Groove.mp3",
        wave: "797877988799888887888888888878888889787798878700",
    },
    Tune {
        file: "go-to-the-picnic.mp3",
        title: "Go to the Picnic",
        author: "Loyalty Freak Music",
        mood: Mood::Bright,
        seconds: 187.0,
        db: -17.0,
        bytes: 7544987,
        sha256: "dbeaad7bb137f39f5d3e7ee5c83b2ac53f4963cc92f3d3fe6321c490e1760cf1",
        url: "https://archive.org/download/LoyaltyFreakMusicPOSITIVEATTITUDE20170920175908839/Loyalty_Freak_Music_-_01_-_Go_to_the_Picnic.mp3",
        wave: "677878888887787788989987788857889889888887875652",
    },
    Tune {
        file: "sweet-sun.mp3",
        title: "Sweet Sun",
        author: "Loyalty Freak Music",
        mood: Mood::Bright,
        seconds: 119.5,
        db: -18.0,
        bytes: 4843926,
        sha256: "0e78c97159d005e5727fb8c406c1613047f17bfe74450d37e941dafbfe0975fa",
        url: "https://archive.org/download/LoyaltyFreakMusicPOSITIVEATTITUDE20170920175908839/Loyalty_Freak_Music_-_04_-_Sweet_Sun.mp3",
        wave: "766777777888899889887777777887777777899889998995",
    },
    Tune {
        file: "yippee.mp3",
        title: "Yippee!",
        author: "Loyalty Freak Music",
        mood: Mood::Bright,
        seconds: 130.1,
        db: -17.0,
        bytes: 5270244,
        sha256: "6e227853ce8ef7094aa3847f62e8c032794ff45a46d5e3d510d69eccc8b6d564",
        url: "https://archive.org/download/LoyaltyFreakMusicPOSITIVEATTITUDE20170920175908839/Loyalty_Freak_Music_-_08_-_Yippee_.mp3",
        wave: "766777787877666767677878878766766766787877889980",
    },
    Tune {
        file: "roller-fever.mp3",
        title: "Roller Fever",
        author: "Loyalty Freak Music",
        mood: Mood::Bright,
        seconds: 145.6,
        db: -17.0,
        bytes: 3503816,
        sha256: "ad9521d17db4733ddbe4691d4810cc2a337c087ecc465ba4704af253511fadad",
        url: "https://archive.org/download/LoyaltyFreakMusic-ROLLERDISCODANCEDANCE/Loyalty%20Freak%20Music%20-%20ROLLER%20DISCO%20DANCE%20DANCE%20-%2001%20Roller%20Fever.mp3",
        wave: "668778888888888887778888889887778898887888888310",
    },
    Tune {
        file: "dance-robot-activate.mp3",
        title: "Dance Robot Activate",
        author: "Loyalty Freak Music",
        mood: Mood::Bright,
        seconds: 159.0,
        db: -17.0,
        bytes: 3909707,
        sha256: "fdb0815b7527a409073b85f82a919024023935d349eafaeaa7f95f96f624990e",
        url: "https://archive.org/download/LoyaltyFreakMusic-ROLLERDISCODANCEDANCE/Loyalty%20Freak%20Music%20-%20ROLLER%20DISCO%20DANCE%20DANCE%20-%2002%20Dance%20Robot%20ACTIVATE.mp3",
        wave: "447887878889568888878788887887787778989889895300",
    },
    Tune {
        file: "grab-a-partner.mp3",
        title: "Grab a Partner",
        author: "Loyalty Freak Music",
        mood: Mood::Bright,
        seconds: 191.7,
        db: -18.0,
        bytes: 4630220,
        sha256: "113f0ed518990d77030382c8f7efc798e705171f891679a954829342f01f7fad",
        url: "https://archive.org/download/LoyaltyFreakMusic-ROLLERDISCODANCEDANCE/Loyalty%20Freak%20Music%20-%20ROLLER%20DISCO%20DANCE%20DANCE%20-%2005%20Grab%20A%20Partner.mp3",
        wave: "677855576777778666767777897898666766777788978971",
    },
    Tune {
        file: "party-time.mp3",
        title: "Party Time",
        author: "Loyalty Freak Music",
        mood: Mood::Bright,
        seconds: 140.8,
        db: -20.0,
        bytes: 3523781,
        sha256: "58470e231ebc993b9fd7af060c2be9f7bbc7ae420e075d315f6ebd9bc42216f7",
        url: "https://archive.org/download/LoyaltyFreakMusic-GAMEJAMVOL1/Loyalty%20Freak%20Music%20-%20GAME%20JAM%20VOL1%20%21%21%21%20-%2011%20Party%20time.mp3",
        wave: "888857888888888888888768888888776779999678888888",
    },
    Tune {
        file: "dancing-in-the-street.mp3",
        title: "Dancing in the Street",
        author: "Loyalty Freak Music",
        mood: Mood::Lofi,
        seconds: 158.6,
        db: -17.0,
        bytes: 6425617,
        sha256: "4bae16104c9bb6bf9f3937b75c94baf6bcf338626e60fd6509fac982c1303690",
        url: "https://archive.org/download/loyalty-freak-music-lofi-ambient-songs/Loyalty%20Freak%20Music%20-%20LOFI%20AMBIENT%20SONGS%20%21%20-%2002%20Lack%20of%20Color%20-%20Dancing%20in%20the%20street.mp3",
        wave: "323454576667667866676666678888988998778877877871",
    },
    Tune {
        file: "aeroplane.mp3",
        title: "Aeroplane",
        author: "Loyalty Freak Music",
        mood: Mood::Lofi,
        seconds: 134.4,
        db: -15.0,
        bytes: 5456004,
        sha256: "eeabd714c524b4f8b206463ab4b836aaf5d2a17fca36578c9f179cb3026d3acb",
        url: "https://archive.org/download/loyalty-freak-music-lofi-ambient-songs/Loyalty%20Freak%20Music%20-%20LOFI%20AMBIENT%20SONGS%20%21%20-%2003%20Lack%20of%20Color%20-%20Aeroplane.mp3",
        wave: "555566656776787777866757655785978776877787867841",
    },
    Tune {
        file: "sugar-and-coffee.mp3",
        title: "Sugar and Coffee",
        author: "Loyalty Freak Music",
        mood: Mood::Lofi,
        seconds: 106.8,
        db: -14.0,
        bytes: 4352548,
        sha256: "e78b083a8bb3a81e86c7a294b44c1ce60b4edf9e3d81061f67d14eb72901e025",
        url: "https://archive.org/download/loyalty-freak-music-lofi-ambient-songs/Loyalty%20Freak%20Music%20-%20LOFI%20AMBIENT%20SONGS%20%21%20-%2008%20Lack%20of%20Color%20-%20Sugar%20and%20coffee.mp3",
        wave: "354364444454457556666788789887988897888997788751",
    },
    Tune {
        file: "city-lights-at-night.mp3",
        title: "City Lights at Night",
        author: "Ondrosik",
        mood: Mood::Lofi,
        seconds: 190.2,
        db: -13.0,
        bytes: 5033814,
        sha256: "47587641db646708facb4e636564ad0e4ff9970db86950c38425aad3b86b4b91",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/City%20lights%20at%20night.mp3",
        wave: "466999988999988888888988899998999989999989999751",
    },
    Tune {
        file: "coffee-time.mp3",
        title: "Coffee Time",
        author: "Loyalty Freak Music",
        mood: Mood::Lofi,
        seconds: 82.3,
        db: -19.0,
        bytes: 1120313,
        sha256: "c92a832e71319bf8476326e582a15ca9ffd67ea229b8ca084c7e97a0deef93a5",
        url: "https://archive.org/download/LoyaltyFreakMusic-GAMEJAMVOL1/Loyalty%20Freak%20Music%20-%20GAME%20JAM%20VOL1%20%21%21%21%20-%2010%20Coffee%20time.mp3",
        wave: "888888888888888888888888888888886979796879797968",
    },
    Tune {
        file: "for-ivanka-2.mp3",
        title: "For Ivanka",
        author: "Ondrosik",
        mood: Mood::Film,
        seconds: 177.7,
        db: -11.0,
        bytes: 3855026,
        sha256: "7bab2c7e8b04c45601099272be198b821c1186c90ad7f6df5b5df9faaf67344c",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/For%20Ivanka%202%20-%20full%20orchestral%20version.mp3",
        wave: "677768767777668776777779888888879897888897777620",
    },
    Tune {
        file: "calm-before-the-storm.mp3",
        title: "Calm Before the Storm",
        author: "Ondrosik",
        mood: Mood::Film,
        seconds: 142.5,
        db: -12.0,
        bytes: 2959563,
        sha256: "83212513757baa72114e5d6db049aaf70a1e088c4965494528a9e82f9df99e85",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/Calm%20Before%20the%20Storm.mp3",
        wave: "565685567559657557555545456664464756554547443000",
    },
    Tune {
        file: "enchanted-valley.mp3",
        title: "Enchanted Valley",
        author: "Ondrosik",
        mood: Mood::Film,
        seconds: 135.5,
        db: -9.0,
        bytes: 3097384,
        sha256: "2673d034cffe38681286e9197678e3d3c06e1d39c00e7275503552a2dbc58f69",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/Enchanted%20Valley.mp3",
        wave: "444477767786776677777878898998788899988787978770",
    },
    Tune {
        file: "forward-momentum.mp3",
        title: "Forward Momentum",
        author: "Ondrosik",
        mood: Mood::Film,
        seconds: 52.3,
        db: -9.0,
        bytes: 1155979,
        sha256: "0739b6d083c28c1d9ad7a42a523cf8d348343fc0134e8e648890cbf1fe59ea28",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/Forward%20Momentum.mp3",
        wave: "454445535444444444449641453455366655655545543100",
    },
    Tune {
        file: "endless-runner.mp3",
        title: "Endless Runner",
        author: "Ondrosik",
        mood: Mood::Game,
        seconds: 198.3,
        db: -11.0,
        bytes: 4657983,
        sha256: "49720349fe456c1365e7ee6bbf045bbce91b96f5cd38aeff7a432baafd80476a",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/endless%20runner.mp3",
        wave: "798878878787878889988898988888899998888888888886",
    },
    Tune {
        file: "bounce-bounce.mp3",
        title: "Bounce Bounce",
        author: "Ondrosik",
        mood: Mood::Game,
        seconds: 124.9,
        db: -10.0,
        bytes: 2770011,
        sha256: "c35d84afb45df07c25098d04faf9ebdde147e6c72123c7c7941d13c5d66e807e",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/bounce%20bounce.mp3",
        wave: "223343456542345546767565563344444799899897667650",
    },
    Tune {
        file: "labirint.mp3",
        title: "Labirint",
        author: "Ondrosik",
        mood: Mood::Game,
        seconds: 110.7,
        db: -14.0,
        bytes: 2539842,
        sha256: "5e99360e008b7149b9d2b4bea6b5d9d94bbf4b959bcc4d4ea0813cb639c9a184",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/labirint.mp3",
        wave: "565766666565666556556645888787977878878887767620",
    },
    Tune {
        file: "quick-spark.mp3",
        title: "Quick Spark",
        author: "Ondrosik",
        mood: Mood::Game,
        seconds: 42.2,
        db: -12.0,
        bytes: 1004935,
        sha256: "b83c636ee9365d83a57253c39a0a9e9ba5ec0c3ecf5b37878313bfebab727f52",
        url: "https://archive.org/download/Ondrosik-Free-music-catalog/Quick%20Spark.mp3",
        wave: "677777778988989767867785787757788766677797730000",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shelf_is_whole() {
        for (i, t) in TUNES.iter().enumerate() {
            assert!(t.sha256.len() == 64 && t.url.starts_with("https://archive.org/download/"));
            assert!(t.wave.bytes().all(|b| b.is_ascii_digit()) && t.seconds > 10.0);
            assert!(TUNES[..i].iter().all(|o| o.file != t.file));
        }
        assert!(Mood::ALL.iter().all(|m| TUNES.iter().any(|t| t.mood == *m)));
    }
}
