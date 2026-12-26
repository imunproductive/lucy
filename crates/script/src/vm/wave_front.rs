//! The timed form of a shockwave (`m_04F3240D`; Reinhardt's Earthshatter
//! `00BE` st0, `vm/shockwave.rs`): its front runs over the ground, step by
//! step ([`lucy_physics::shock_front`]), and strikes the bodies it is under.
//!
//! Client (image base 0x7FF788F10000): the begin `0x7FF789BA2510` seeds the
//! front and sends nothing. The update `0x7FF789BA5270` runs once a frame,
//! at its last millisecond. The wave's reach is `16 ms × steps / (radius /
//! speed)` of its radius, the steps counted by the front itself from 1, not
//! the milliseconds since the begin; short of the radius it is sent
//! (`0x7FF789BBD0D0`), at the radius the state finishes without another.
//! Sending it takes the front on to the reach, its sweeps with the filter
//! `m_9A8CA980`, then tests the bodies of the search that the output array
//! doesn't hold: `0x7FF789BB4760` wants the front under a body where it
//! stands (`Front::covers`, its ray with the filter `m_3D667CE3`), and then
//! under four of the five places it stood 25 to 125 ms before (a place it
//! has no record of counts).
//!
//! What a sweep meets: the map; the entities its filter passes, as the
//! scene query `0x7FF789AFEEB0` tests them. The front's own filter passes
//! every kind but heroes, not a friendly one: an enemy's barrier or turret
//! stops the wave, a body and an ally's barrier don't. An entity with
//! target tag `02A0` (a payload) is met by its moving shapes alone (the
//! query's tag list `+0x160`: categories `0x18`, bodies `0x1000`).

use super::{
    shockwave::{CLASS, Found},
    targets::{BodyFilter, TAG_LISTS, is_set},
    *,
};
use lucy_physics::{
    contact::math::{ContactFrame, Vec3},
    shock_front::{Front, FrontCast, FrontHit, FrontScene, Obstacle, RADIUS, Wave, wrapped},
};

/// The filter of the front's sweeps, and the one of the ray to a body.
const FRONT_FILTER: &str = "m_9A8CA980";
const SIGHT_FILTER: &str = "m_3D667CE3";
const PROFILE: &str = "m_C1903771";
/// Target tags `02A0` and `003A`.
const PAYLOAD: u64 = 0x0D60_0000_0000_02A0;
const BARRIER: u64 = 0x0D60_0000_0000_003A;
/// Fields the timed form reads that the server doesn't model.
const UNMODELLED: &[&str] = &["m_8DCA77B6", "m_1C2A9945", "m_43478CAD"];
/// A frame in seconds, as the client multiplies it.
const FRAME_SECONDS: f32 = FRAME_MS as f32 * 1000.0 * 0.000_001;

/// The places a body's trail keeps, and the time between them.
pub const TRAIL: usize = 5;
pub const TRAIL_STEP_MS: f64 = 25.0;
/// How many of them the front must be under.
const TRAIL_MET: usize = 4;

/// What stands in the match beside the map and the bodies, and where the
/// bodies were: what a wave's front meets.
#[derive(Clone, Debug, Default)]
pub struct Surroundings {
    pub actors: Vec<ModelActor>,
    pub trails: Vec<BodyTrail>,
}

/// An entity the match made (a barrier, a turret) with a model rays meet.
#[derive(Clone, Debug)]
pub struct ModelActor {
    pub entity: u32,
    /// Its definition (`003`), which names its model.
    pub definition: u64,
    /// The body whose it is, or itself.
    pub party: u32,
    /// Its team index (-1 none, 4 a free-for-all's).
    pub team: i64,
    /// Its filter word (component 26).
    pub filter: u64,
    pub tags: Option<BTreeSet<u64>>,
    pub frame: ContactFrame,
}

/// Where a body stood [`TRAIL_STEP_MS`] and more before now; none where it
/// has no record.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyTrail {
    pub entity: u32,
    pub feet: [Option<[f64; 3]>; TRAIL],
}

/// How a hull cast meets an entity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Admission {
    /// It passes it.
    Passes,
    Meets {
        hostile: bool,
    },
    /// It meets its moving shapes alone.
    Moving,
}

/// A sweep of the hull of `points`, each from a moving point (that point
/// alone when there are none), through the map and the entities `admit` gives.
pub struct HullCast<'a> {
    pub start: Vec3,
    pub end: Vec3,
    pub points: &'a [Vec3],
    pub radius: f32,
    pub profile: Option<u64>,
    pub actors: &'a [ModelActor],
    pub admit: &'a dyn Fn(u32) -> Admission,
}

/// A running front and the reach it is at.
#[derive(Clone, Debug, PartialEq)]
pub struct WaveFront {
    pub front: Front,
    pub reach: f32,
}

impl WaveFront {
    /// The rows of the state's networked list (`0x7FF789BC3683`): each
    /// segment's middle and half width in 65536ths of a turn, and the bits
    /// of its height.
    pub(crate) fn rows(&self) -> Vec<Value> {
        let rounded = |angle: f32| {
            let half = if angle >= 0.0 { 0.5 } else { -0.5 };
            (angle + half) as i32 as u16
        };
        self.front
            .segments()
            .iter()
            .map(|segment| {
                let middle = rounded((wrapped(segment.angle) * 65_536.0) * 0.159_154_94);
                let half = rounded(segment.half * 10_430.378);
                Value::Array(vec![
                    Value::Integer(middle.into()),
                    Value::Integer(half.into()),
                    Value::Integer(segment.height.to_bits().into()),
                ])
            })
            .collect()
    }
}

/// A filter of the wave's casts, and its ray profile. The component-128
/// rules `m_93FA1642` meet nothing the match makes (`vm/targets.rs`).
struct SceneFilter {
    filter: BodyFilter,
    profile: Option<u64>,
}

impl SceneFilter {
    fn read(fields: &Json, name: &'static str) -> Result<Self, &'static str> {
        let config = field(fields, name);
        Ok(Self {
            filter: BodyFilter::read(config, &[PROFILE, TAG_LISTS[0], TAG_LISTS[1], TAG_LISTS[2]])?,
            profile: rays::profile(config).map_err(|_| name)?,
        })
    }
}

/// The world as one filter's casts of the wave meet it.
struct WaveScene<'a, W: World + ?Sized> {
    world: &'a W,
    map: &'a dyn MapRays,
    site: Site,
    filter: &'a SceneFilter,
    /// The caster's body and team.
    party: u32,
    team: Option<i64>,
    actors: &'a [ModelActor],
}

impl<W: World + ?Sized> WaveScene<'_, W> {
    fn actor(&self, entity: u32) -> Option<&ModelActor> {
        self.actors.iter().find(|actor| actor.entity == entity)
    }

    fn tagged(&self, entity: u32, tag: u64) -> bool {
        match self.actor(entity) {
            Some(actor) => actor.tags.as_ref().is_some_and(|tags| tags.contains(&tag)),
            None => self
                .world
                .has_target_tag(self.site, entity, tag)
                .unwrap_or(false),
        }
    }

    fn admission(&self, entity: u32) -> Admission {
        // A placeable of the map has no team and none of the kinds a
        // filter names.
        let (word, hostile) = self.actor(entity).map_or((0, true), |actor| {
            let ours = actor.party == self.party
                || !matches!(actor.team, -1 | 4) && Some(actor.team) == self.team;
            (actor.filter, !ours)
        });
        if !self
            .filter
            .filter
            .passes_entity(word, hostile, |tag| self.tagged(entity, tag))
        {
            Admission::Passes
        } else if self.tagged(entity, PAYLOAD) {
            Admission::Moving
        } else {
            Admission::Meets { hostile }
        }
    }
}

impl<W: World + ?Sized> FrontScene for WaveScene<'_, W> {
    type Error = &'static str;

    fn cast(&mut self, cast: &FrontCast<'_>) -> Result<Option<FrontHit>, Self::Error> {
        let hit = self
            .map
            .hull_cast(&HullCast {
                start: cast.start,
                end: cast.end,
                points: cast.points,
                radius: RADIUS,
                profile: self.filter.profile,
                actors: self.actors,
                admit: &|entity| {
                    if cast.ignore.contains(&entity) {
                        Admission::Passes
                    } else {
                        self.admission(entity)
                    }
                },
            })
            .ok_or("map")?;
        Ok(hit.map(|hit| {
            let payload = hit.entity != 0 && self.tagged(hit.entity, PAYLOAD);
            FrontHit {
                point: hit.point,
                normal: hit.normal,
                fraction: hit.fraction,
                entity: hit.entity,
                obstacle: Obstacle {
                    payload,
                    barrier: hit.entity != 0 && self.tagged(hit.entity, BARRIER),
                    top: payload.then(|| self.map.entity_top(hit.entity)).flatten(),
                },
            }
        }))
    }
}

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    /// The front at its begin.
    pub(super) fn begin_front(&mut self, key: StateKey, node: &Node) {
        let id = key.instance;
        let site = self.site(id, node);
        let wave = self
            .wave(id, node)
            .and_then(|wave| Ok((wave, self.wave_number(id, node, "m_D45E22FA")? as f32)));
        let (wave, yaw) = match wave {
            Ok(wave) => wave,
            Err(name) => return self.assume(site, &format!("{CLASS} {name}"), "hits nothing"),
        };
        let carried = self
            .world
            .related_entity(site, EntityRelation::MovementParent, site.entity)
            .filter(|&parent| parent != 0)
            .and_then(|parent| self.world.has_target_tag(site, parent, PAYLOAD))
            .unwrap_or(false);
        self.state_mut(key).expect("shockwave").front = Some(WaveFront {
            front: Front::new(&wave, yaw, carried),
            reach: 0.0,
        });
    }

    /// The frame's update of a timed wave.
    pub(super) fn update_front(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        if self.machine.now_ms % FRAME_MS != FRAME_MS - 1 {
            return Ok(());
        }
        let id = key.instance;
        let [radius, seconds] = self.wave_time(id, node);
        let state = self.state(key).expect("shockwave");
        // A wave the server can't run has none, and ends when it would.
        let steps = state.front.as_ref().map_or_else(
            || ((self.machine.now_ms - state.start_ms) / FRAME_MS + 1) as u32,
            |running| running.front.steps(),
        );
        let share = if seconds <= 0.000_1 {
            1.0
        } else {
            (FRAME_SECONDS * steps as f32) / seconds
        };
        let reach = share.clamp(0.0, 1.0) * radius;
        if reach >= radius {
            return self.post(id, Event::Finish(key.raw));
        }
        if reach <= f32::EPSILON {
            return Ok(());
        }
        // Out of the state while its casts borrow the world.
        let Some(mut running) = self.state_mut(key).and_then(|state| state.front.take()) else {
            return Ok(());
        };
        running.reach = reach;
        let sent = match self.wave_found(id, node) {
            Some(found) => {
                let hits = self.front_hits(id, node, &mut running, &found);
                Some((found, hits))
            }
            None => None,
        };
        self.state_mut(key).expect("shockwave").front = Some(running);
        match sent {
            Some((found, hits)) => self.add_hits(id, node, found, hits),
            None => Ok(()),
        }
    }

    /// The wave as its node evaluates now.
    fn wave(&mut self, id: u16, node: &Node) -> Result<Wave, &'static str> {
        if let Some(name) = UNMODELLED
            .iter()
            .find(|name| is_set(field(&node.fields, name)))
        {
            return Err(name);
        }
        let centre = self.wave_shape(id, node, 0.0)?.centre;
        Ok(Wave {
            centre: centre.map(|lane| lane as f32),
            angle: self.wave_number(id, node, "m_A30B383E")? as f32,
            stride: FRAME_SECONDS * self.wave_number(id, node, "m_speed")? as f32,
            climb: self.wave_number(id, node, "m_E81B2985")? as f32,
            drop: self.wave_number(id, node, "m_FF3B7DF2")? as f32,
        })
    }

    /// Take the front on to its reach: the bodies it is under that `found`
    /// doesn't hold.
    fn front_hits(
        &mut self,
        id: u16,
        node: &Node,
        running: &mut WaveFront,
        found: &Found,
    ) -> Result<Vec<u32>, &'static str> {
        let wave = self.wave(id, node)?;
        let shape = self.wave_shape(id, node, f64::from(running.reach))?;
        let probe = self.wave_number(id, node, "m_525E5A40")? as f32;
        let fronts = SceneFilter::read(&node.fields, FRONT_FILTER)?;
        let sights = SceneFilter::read(&node.fields, SIGHT_FILTER)?;
        let candidates = self.wave_bodies(id, node, &shape, found)?;
        let site = self.site(id, node);
        let party = self
            .world
            .related_entity(site, EntityRelation::Owner, site.entity)
            .filter(|&owner| expr::valid_entity(owner))
            .unwrap_or(site.entity);
        let team = self.world.entity_team(site, party);
        let world = &*self.world;
        let map = world.map_rays().ok_or("map")?;
        let around = world.surroundings(site);
        let mut scene = WaveScene {
            world,
            map,
            site,
            filter: &fronts,
            party,
            team,
            actors: around.map_or(&[], |around| &around.actors),
        };
        running.front.step(&wave, running.reach, &mut scene)?;
        scene.filter = &sights;
        let ahead = shape.direction.map(|lane| lane as f32);
        let mut covers = |feet: [f64; 3], radius: f64| {
            let feet = feet.map(|lane| lane as f32);
            running
                .front
                .covers(&wave, ahead, feet, radius as f32, probe, |start, end| {
                    scene.cast(&FrontCast {
                        start,
                        end,
                        points: &[],
                        ignore: &[],
                    })
                })
        };
        let mut hits = Vec::new();
        for body in candidates {
            if !covers(body.feet, body.radius)? {
                continue;
            }
            let trail = around
                .and_then(|around| {
                    around
                        .trails
                        .iter()
                        .find(|trail| trail.entity == body.entity)
                })
                .map_or([None; TRAIL], |trail| trail.feet);
            let mut met = 0;
            for feet in trail {
                met += usize::from(match feet {
                    Some(feet) => covers(feet, body.radius)?,
                    None => true,
                });
                if met == TRAIL_MET {
                    hits.push(body.entity);
                    break;
                }
            }
        }
        Ok(hits)
    }
}
