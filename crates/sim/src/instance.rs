//! Match entry and roster messages shared by team modes and free-for-all.
//!
//! Client research (1.74): 20300 is "load this map with this mode". Its
//! +0x500 must equal the client's command frame length in microseconds
//! (0x7FF7896E94B0), else error 262445 (tournament mode uses its own
//! tank_TournamentModeTickRate); +0x519 must match a byte that is 0 (error
//! 262455). +0x78 is the instance type (world system 0x38 +0x18): with 9
//! (ranked, on a competitive card) the team list shows each player's rank
//! (component 29) in place of level and frame (0x7FF789A15CC9,
//! 0x7FF789A1D8E0). The 1064-byte game struct of 20300 and 20301 holds the
//! mode, the players and their teams; a team's +0x60 is its number and +0x61
//! its size, from which the hero select team list takes its empty slots
//! (0x7FF789CADB40). ClientInGame 20308 `{4 flags, card}` is a player's card
//! for the client's player list, keyed by the id in his entity's component 29
//! (0x7FF7896E88B0); with the first and fourth flag on it also posts "NAME
//! joined the game." (or left, or started spectating) in the chat. The client
//! keeps a card unless it has one with a newer +0x30 for the same id
//! (0x7FF789529C90). A card is about 90 bytes.
//!
//! The training bots' stand-in controllers are participants (see
//! `scene.rs`) with no roster slot, and the roster names the players
//! alone, as the Python reference's did. leafall903/ORPHEUS (MIT) `kjs`
//! 2f85cee `match.py` `game_struct` also put each bot in the roster (its
//! name as the record at its controller's slot, its controller in its
//! team's list), and its Tab board then had a row per bot; retail's
//! Practice Range board has none (the user, 2026-11-13), the kill feed
//! names the bots without it (`refs/reports/KillFeed.md`), and fifteen bot
//! records pushed the Range's 20300 past a datagram.
//!
//! The roster goes whole in one datagram. The client's socket read takes
//! 1264 bytes (0x7FF789312160), and the one stream it joins from pieces
//! (datagram kind 15, 0x7FF7896B5310) is the replay data 25010 announces
//! (0x7FF7896B7510 -> 0x7FF789A6D970), so a message that doesn't fit can't
//! be split: [`fit_names`] shortens the names instead. The client draws a
//! player's name from his component 29, not from here
//! (`refs/reports/KillFeed.md`).

use lucy_content::maps::GameMap;
use lucy_wire::{
    entity::{MAX_PAYLOAD, WorldError, frame},
    jam::codec::{
        Fields, Schemas,
        Value::{Array, String, Struct, Unsigned},
    },
    messages::{Message, encode},
};

pub const RETAIL_QUANTA: u32 = 16_000;
pub const TOURNAMENT_QUANTA: u32 = 7_000;
pub const FREE_FOR_ALL_TEAM: u8 = 4;

/// The game struct's teams (`#0.#0.#0.#4`): each team's number (`+0x60`)
/// and size (`+0x61`), the map's team sizes; a free-for-all game has one
/// team, [`FREE_FOR_ALL_TEAM`], of the first size. The mode graph's "team
/// is full" (`STU_A5B9EAAD`) reads the same sizes.
pub fn team_entries(map: &GameMap) -> Vec<(u8, u8)> {
    let capacity = |team: usize| map.team_sizes.get(team).copied().unwrap_or(0);
    if map.free_for_all {
        vec![(FREE_FOR_ALL_TEAM, capacity(0))]
    } else {
        vec![(0, capacity(0)), (1, capacity(1))]
    }
}

pub struct Member<'a> {
    pub entity: u32,
    pub name: &'a str,
    pub team: u8,
    pub gone: bool,
    pub ranked: bool,
}

pub struct Instance<'a> {
    pub map: &'a GameMap,
    pub members: &'a [Member<'a>],
}

impl Instance<'_> {
    fn roster(&self, viewer: u32) -> Fields {
        let playing = || self.members.iter().filter(|member| !member.gone);
        let record = |name: &str| Struct(Fields::from([(0x50, String(name.into()))]));
        let records: Vec<_> = playing().map(|member| record(member.name)).collect();
        let team = |number, size| {
            let in_team = |team| self.map.free_for_all || team == number;
            let slots = playing()
                .filter(|member| in_team(member.team))
                .map(|member| entity(member.entity))
                .collect();
            Struct(Fields::from([
                (0x18, Array(slots)),
                (0x60, Unsigned(u64::from(number))),
                (0x61, Unsigned(u64::from(size))),
            ]))
        };
        let teams = team_entries(self.map)
            .into_iter()
            .map(|(number, size)| team(number, size))
            .collect();
        let roster = Fields::from([
            (0, Struct(Fields::from([(0, Array(records))]))),
            (0xb0, Unsigned(self.map.mode_guid)),
            (0xc0, Array(teams)),
            (0xd8, Array(vec![entity(viewer)])),
        ]);
        Fields::from([(
            0,
            Struct(Fields::from([(0, Struct(roster)), (0x274, Unsigned(16))])),
        )])
    }

    pub fn load(&self, viewer: u32, quanta: u32) -> Message {
        // A competitive roster keeps its instance type after a ranked player leaves.
        let ranked = self.members.iter().any(|member| member.ranked);
        Message {
            id: 20300,
            fields: Fields::from([
                (0x78, Unsigned(if ranked { 9 } else { 1 })),
                (0x80, Struct(self.roster(viewer))),
                (0x4a8, Unsigned(self.map.map_guid)),
                (0x500, Unsigned(u64::from(quanta))),
                (
                    0x508,
                    Struct(Fields::from([(0, Unsigned(1)), (8, Unsigned(1))])),
                ),
            ]),
        }
    }

    pub fn update(&self, viewer: u32) -> Message {
        Message {
            id: 20301,
            fields: Fields::from([(0x78, Struct(self.roster(viewer)))]),
        }
    }
}

/// Cut the longest names of the roster (the others keep theirs) until its
/// 20300, the longer of its messages, fits a datagram: twelve names of 24
/// Cyrillic letters make 1468 bytes of the [`MAX_PAYLOAD`] 1230. An error
/// when it doesn't fit without names either (more than 21 players).
pub fn fit_names(
    map: &GameMap,
    members: &mut [Member<'_>],
    schemas: &Schemas,
) -> Result<(), WorldError> {
    let load = Instance { map, members }.load(u32::MAX, RETAIL_QUANTA);
    let length = datagram_len(schemas, &load)?;
    if length <= MAX_PAYLOAD {
        return Ok(());
    }
    let names = || members.iter().filter(|member| !member.gone);
    let bytes: usize = names().map(|member| member.name.len()).sum();
    let longest = names().map(|member| member.name.len()).max().unwrap_or(0);
    let most = (0..=longest)
        .rev()
        .find(|&most| {
            let cut: usize = names().map(|member| member.name.len().min(most)).sum();
            length - bytes + cut <= MAX_PAYLOAD
        })
        .ok_or(WorldError::ReliableMessageDoesNotFit)?;
    for member in members {
        let ends = member.name.char_indices().map(|(at, c)| at + c.len_utf8());
        let end = ends.take_while(|&end| end <= most).last().unwrap_or(0);
        member.name = &member.name[..end];
    }
    Ok(())
}

/// The payload of a datagram with this message alone, at its longest.
fn datagram_len(schemas: &Schemas, message: &Message) -> Result<usize, WorldError> {
    let encoded = encode(schemas, message.id, &message.fields)?;
    Ok(frame(u32::MAX, u32::MAX, 0, &[(0, encoded)], &[], &[])?.len())
}

pub fn ownership(viewer: u32) -> Message {
    Message {
        id: 20302,
        fields: Fields::from([
            (0x78, entity(viewer)),
            (0x7c, lucy_wire::jam::codec::Value::Bool(false)),
            (0x80, Unsigned(0)),
        ]),
    }
}

fn entity(id: u32) -> lucy_wire::jam::codec::Value {
    Struct(Fields::from([(0, Unsigned(u64::from(id)))]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members() -> [Member<'static>; 3] {
        [
            Member {
                entity: 0x1000,
                name: "Blue",
                team: 0,
                gone: false,
                ranked: false,
            },
            Member {
                entity: 0x2000,
                name: "Retired",
                team: 1,
                gone: true,
                ranked: true,
            },
            Member {
                entity: 0x3000,
                name: "Red",
                team: 1,
                gone: false,
                ranked: false,
            },
        ]
    }

    #[test]
    fn instance_preserves_ranked_type_after_a_member_leaves() {
        let members = members();
        let map = GameMap::practice_range();
        let instance = Instance {
            map: &map,
            members: &members,
        };
        let initial = instance.load(members[0].entity, TOURNAMENT_QUANTA);
        assert_eq!(initial.fields[&0x78], Unsigned(9));
        assert_eq!(initial.fields[&0x500], Unsigned(7000));
        assert_eq!(
            instance.update(members[0].entity).fields[&0x78],
            initial.fields[&0x80]
        );
        let active_only = Instance {
            members: &members[..1],
            ..instance
        };
        assert_eq!(
            active_only.load(members[0].entity, RETAIL_QUANTA).fields[&0x78],
            Unsigned(1)
        );
    }

    /// A 20300 is 448 bytes and 37 a player besides his name; 1230 fit.
    #[test]
    #[ignore = "requires the game data derived from a 1.74 install (just test-game <install>)"]
    fn a_roster_too_long_for_a_datagram_cuts_only_its_longest_names() {
        let schemas = Schemas::game(&lucy_testkit::runtime_dir()).unwrap();
        let map = GameMap {
            team_sizes: vec![6, 6],
            ..GameMap::practice_range()
        };
        let fit = |names: &[&'static str]| {
            let mut members: Vec<_> = names
                .iter()
                .zip(0..)
                .map(|(name, slot)| Member {
                    entity: 0xa000_0100 + (slot << 8),
                    name,
                    team: (slot % 2) as u8,
                    gone: false,
                    ranked: false,
                })
                .collect();
            fit_names(&map, &mut members, &schemas)?;
            let instance = Instance {
                map: &map,
                members: &members,
            };
            let length = |message| datagram_len(&schemas, &message).unwrap();
            let lengths = [
                length(instance.load(members[0].entity, RETAIL_QUANTA)),
                length(instance.update(members[0].entity)),
            ];
            let names: Vec<_> = members.iter().map(|member| member.name).collect();
            Ok::<_, WorldError>((lengths, names))
        };
        // An account name has at most 24 characters and 58 bytes.
        let latin = "abcdefghijklmnopqrstuvwx";
        let cyrillic = "абвгдежзиклмнопрстуфхцчш";
        let chinese = "一二三四五六七八九十百千万上中下左右前x";
        assert_eq!((cyrillic.len(), chinese.len()), (48, 58));
        // 448 + 12 × (37 + 24): whole.
        assert_eq!(fit(&[latin; 12]).unwrap(), ([1180, 1105], vec![latin; 12]));
        // 338 bytes are left for twelve names: 28 each, 14 letters.
        assert_eq!(
            fit(&[cyrillic; 12]).unwrap(),
            ([1228, 1153], vec!["абвгдежзиклмно"; 12])
        );
        // Six players against six AI heroes, whose 48 bytes stay: 290 are
        // left, 48 each, 16 characters.
        let ai = [
            "Soldier: 76",
            "Torbjörn",
            "Zenyatta",
            "Roadhog",
            "Bastion",
            "Lúcio",
        ];
        let mut names = vec![chinese; 6];
        names.extend(ai);
        let mut cut = vec!["一二三四五六七八九十百千万上中下"; 6];
        cut.extend(ai);
        assert_eq!(fit(&names).unwrap(), ([1228, 1153], cut));
        // Without names 21 players fit (1225), 22 don't.
        assert_eq!(fit(&[latin; 21]).unwrap().0, [1225, 1150]);
        assert!(matches!(
            fit(&[latin; 22]),
            Err(WorldError::ReliableMessageDoesNotFit)
        ));
    }

    #[test]
    #[ignore = "requires the game data derived from a 1.74 install (just test-game <install>)"]
    fn map_load_and_roster_updates_match_python_for_teams_and_free_for_all() {
        use sha2::{Digest, Sha256};

        let schemas = Schemas::game(&lucy_testkit::runtime_dir()).unwrap();
        let members = members();
        // Python's Range was mode 0018 with one player; ours is 005A for a
        // party (`maps.rs` `PYTHON_PRACTICE_RANGE_MODE`), so the comparison
        // takes Python's mode and team size.
        let practice_range = GameMap {
            mode_guid: lucy_content::maps::PYTHON_PRACTICE_RANGE_MODE,
            team_sizes: vec![1, 0],
            ..GameMap::practice_range()
        };
        let free_for_all = GameMap {
            map_guid: 12,
            mode_guid: 34,
            team_sizes: vec![8],
            free_for_all: true,
            ..GameMap::practice_range()
        };
        let cases = [
            (
                Instance {
                    map: &practice_range,
                    members: &members,
                },
                [
                    (
                        513,
                        "96c8620fdd4430e82bdf363c9f1d07dd405581ad7ffd68bda00e13926a9374c3",
                    ),
                    (
                        438,
                        "8b2d19c3c9379c478ce04590af1633e8882ddde0fe26ced16112d1a5dcb62ee9",
                    ),
                ],
            ),
            (
                Instance {
                    map: &free_for_all,
                    members: &members,
                },
                [
                    (
                        494,
                        "4dbcdc55773344208c6cb95ea98d4d8efda57add102a373e4314b4547babe923",
                    ),
                    (
                        419,
                        "59330c72bf73f50b987fe7fe59cb4607e486f4582add1704cec5f035df24c0bf",
                    ),
                ],
            ),
        ];
        for (instance, expected) in cases {
            let load = instance.load(members[0].entity, RETAIL_QUANTA);
            let messages = [load, instance.update(members[2].entity)];
            for (message, (length, digest)) in messages.into_iter().zip(expected) {
                let bytes = encode(&schemas, message.id, &message.fields).unwrap();
                assert_eq!(bytes.len(), length);
                assert_eq!(format!("{:x}", Sha256::digest(bytes.bytes())), digest);
            }
        }
    }
}
