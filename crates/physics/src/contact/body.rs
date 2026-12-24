//! Upright character capsule with ordered static pairs and bounded contacts.
//!
//! Ports `CharacterBody` from `ow174/game/contacts.py`. The immutable
//! world is shared. Candidate lifetimes and warm caches are per body.
//!
//! Client functions: the character move 0x7FF789CCABF0 -> 0x7FF789CC9320
//! (mover +0x14E4 holds the rounds the next move may take). Shape AABB
//! 0x7FF789CEBA90, swept AABB 0x7FF789CEBC60. The proxy's fat AABB follows
//! when the shape leaves it or it gets four margins too loose (0x7FF789CD65F0
//! -> 0x7FF789CDD820). New pairs 0x7FF789CF5800, each at the head of the
//! list; pair filter 0x7FF789D07730. Teleport 0x7FF789D11B60 ->
//! 0x7FF789D10BD0. Stance capsule change 0x7FF789CCAC00 -> 0x7FF789D072F0
//! (contacts stay). Stance fit test 0x7FF789CCAC10 -> 0x7FF789CCA300 with
//! overlap query 0x7FF789D24DC0: no shape within max(0.005, r - 0.02) of the
//! segment; per shape 0x7FF789D05710 (mesh triangles 0x7FF789CF44A0 ->
//! 0x7FF789CEDCF0, polytopes 0x7FF789CEA060, capsules 0x7FF789CDC480, spheres
//! 0x7FF789CDC7F0). Move toward a target 0x7FF789D102D0.
//!
//! Other characters ([`CharacterBody::set_peers`]): the client registers a
//! remote body's capsule as a proxy of its team's category (0x08, 0x10).
//! The local mover's mask (`0x7FF789B463F0`) is 0x1499, both team
//! categories, with its own team's bit cleared when component 31's byte
//! `+0x14DF` is 0 (`STU_6CC90892` clears it while active) or its protected
//! byte `+0x14DA` says so: that is how allies drop out (refs report
//! PlayerHurt.md, "Client tools pass 2 (2026-11-16)"). The server has no
//! such proxies in its static world: a move takes the capsules it is given
//! as round obstacles (the caller passes enemies only), as upstream's
//! `mccree.py` `step_rialto_pose` does with `contacts.py` `PeerShape`.

use std::{collections::HashSet, fmt, sync::Arc};

use crate::{
    contact::cache::{CapsulePose, LOOSE, ProxyContact, encloses},
    contact::gjk::{PointSetSize, SimplexCache, gjk, sweep::MeshProbe},
    contact::hull::HullContactError,
    contact::math::{TINY, Vec3, add, dot, maxps, minps, scale, sub},
    contact::mesh::ContactBounds,
    contact::round::{RoundShape, splat_tiny},
    contact::solver::{Constraint, ContactPlane, project_target},
    contact::triangle::{SKIN, TOUCH, closest_parameters},
    contact::world::{
        ContactQuery, ContactWorld, PROXY_MARGIN, SceneFilter, StaticGeometry, StaticShape,
        WorldHit, overlaps,
    },
};

const MAX_ROUNDS: u32 = 20;
const FIT_SHRINK: f32 = 0.02;
/// Another character's capsule takes both team proxy categories as its
/// mask (`MOVER` in `ow174/game/collision.py`).
const PEER_MASK: u16 = 0x18;

pub struct BodyMove<'a> {
    pub position: Vec3,
    pub planes: &'a [ContactPlane],
    pub touching: bool,
}

pub struct CharacterBody {
    world: Arc<ContactWorld>,
    pose: CapsulePose,
    filter: SceneFilter,
    fat: ContactBounds,
    proxy_moved: bool,
    contacts: Vec<(u32, ProxyContact)>,
    pairs: HashSet<u32>,
    /// The world's switch count when the pairs were last updated.
    epoch: u64,
    /// The capsules of the other characters that block the moves
    /// ([`CharacterBody::set_peers`]).
    peer_capsules: Vec<CapsulePose>,
    /// Native mover scalar 22 gates peer contacts, not map contacts.
    character_collision: bool,
    /// Their contacts during a move, with their fat AABBs.
    peers: Vec<(ContactBounds, ProxyContact)>,
    budget: u32,
    constraints: Vec<Constraint>,
    planes: Vec<ContactPlane>,
}

impl fmt::Debug for CharacterBody {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CharacterBody")
            .field("position", &self.pose.position)
            .field("filter", &self.filter)
            .finish_non_exhaustive()
    }
}

impl CharacterBody {
    pub fn new(world: Arc<ContactWorld>, pose: CapsulePose, category: u16) -> Self {
        Self {
            epoch: world.epoch(),
            world,
            pose,
            filter: SceneFilter::mover(category),
            fat: expanded(pose.bounds(), PROXY_MARGIN),
            proxy_moved: true,
            contacts: Vec::new(),
            pairs: HashSet::new(),
            peer_capsules: Vec::new(),
            character_collision: true,
            peers: Vec::new(),
            budget: MAX_ROUNDS,
            constraints: Vec::new(),
            planes: Vec::new(),
        }
    }

    pub fn position(&self) -> Vec3 {
        self.pose.position
    }

    /// The capsule where it stands now.
    pub fn pose(&self) -> CapsulePose {
        self.pose
    }

    /// The capsules of the other characters that block this body's moves
    /// from now on, in place of the last ones (none at first). Each move
    /// takes them as static obstacles, fresh contacts at the head of its
    /// contact list, ahead of the map's shapes, and drops them when it ends
    /// (upstream `mccree.py` `step_rialto_pose` adds its NPCs' capsules so
    /// for each pose and takes them out after it). Broadphase exclusions
    /// last only for the current round: a later projected sweep can meet a
    /// peer again, as the native pair gather at `0x7FF789D105DE` does.
    /// The ground probe queries these same ownerless mover proxies through
    /// `query_world`; generic sweeps and stance fit use the static world.
    pub fn set_peers(&mut self, peers: impl IntoIterator<Item = CapsulePose>) {
        self.peer_capsules.clear();
        self.peer_capsules.extend(peers);
    }

    /// Whether installed peer capsules block subsequent moves. Native
    /// `0x7FF789B4CBA0` derives this from movement scalar 22, and
    /// `0x7FF789B463F0` removes character categories from the mover mask
    /// when it is false. Static geometry is unaffected. The installed
    /// capsules stay available when character collision is enabled again.
    pub fn set_character_collision(&mut self, enabled: bool) {
        self.character_collision = enabled;
    }

    pub fn radius(&self) -> f32 {
        self.pose.radius
    }

    /// ADAA70's actual 8/16/24 mover category. Blink's sphere queries use
    /// this value; its separate triangle helper uses fixed category 64.
    pub fn category(&self) -> u16 {
        self.filter.mask
    }

    pub fn world(&self) -> &ContactWorld {
        &self.world
    }

    pub(crate) fn query_world(&self) -> ContactQuery<'_> {
        ContactQuery {
            world: &self.world,
            peers: &self.peer_capsules,
        }
    }

    pub fn fresh_at(&self, position: Vec3) -> Self {
        self.fresh(CapsulePose {
            position,
            ..self.pose
        })
    }

    /// A new body in this one's world, of its mask, with the capsule
    /// `pose` (a temporary character, `0x7FF789CCAB30`).
    pub fn fresh(&self, pose: CapsulePose) -> Self {
        Self::new(Arc::clone(&self.world), pose, self.category())
    }

    /// This new body, meeting only the `bodies` categories
    /// ([`SceneFilter::bodies`]).
    pub fn meeting(mut self, bodies: u16) -> Self {
        self.filter.bodies = bodies;
        self
    }

    /// The world it moves in, shared.
    pub fn shared_world(&self) -> Arc<ContactWorld> {
        Arc::clone(&self.world)
    }

    /// Query the same upright capsule and mask without changing its contact state.
    pub fn sweep(&self, start: Vec3, end: Vec3) -> Result<Option<WorldHit>, PointSetSize> {
        self.world.scene_sweep(MeshProbe {
            points: &[[0.0, self.pose.radius, 0.0], [0.0, self.pose.top, 0.0]],
            radius: self.pose.radius,
            start,
            end,
            category: self.category(),
        })
    }

    pub fn teleport(&mut self, position: Vec3) {
        if self.pose.position != position {
            self.pose.position = position;
            self.move_proxy(self.pose.bounds());
        }
    }

    /// A new capsule size without the fit test, its contacts kept (the
    /// client's stance capsule change `0x7FF789CCAC00`, as a `MoveTo`'s
    /// free-spot search grows its capsule, `0x7FF789C4A8A0`).
    pub fn reshape(&mut self, radius: f32, top: f32) {
        self.pose = CapsulePose {
            radius,
            top,
            ..self.pose
        };
        self.move_proxy(self.pose.bounds());
    }

    pub fn try_resize(&mut self, radius: f32, top: f32) -> Result<bool, HullContactError> {
        if !self.fits(radius, top)? {
            return Ok(false);
        }
        self.pose = CapsulePose {
            radius,
            top,
            ..self.pose
        };
        self.move_proxy(self.pose.bounds());
        self.update_pairs();
        Ok(true)
    }

    pub fn fits(&self, radius: f32, top: f32) -> Result<bool, HullContactError> {
        if radius
            .partial_cmp(&SKIN)
            .is_none_or(std::cmp::Ordering::is_lt)
        {
            return Ok(false);
        }
        let reach = maxps(TOUCH, radius - FIT_SHRINK);
        let capsule = CapsulePose {
            radius,
            top,
            ..self.pose
        }
        .world_capsule();
        let bounds = segment_bounds(capsule.a, capsule.b, reach);
        for id in self.world.query(bounds) {
            let shape = &self.world.shapes()[id as usize];
            if self.filter.admits(shape.filter())
                && overlaps_segment(shape, [capsule.a, capsule.b], reach, self.category())?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn move_capsule(
        &mut self,
        displacement: Vec3,
        dt: f32,
    ) -> Result<BodyMove<'_>, HullContactError> {
        let rounds = self.budget;
        let (current, passes_total) = self.move_rounds(displacement, dt, rounds)?;
        self.budget = if passes_total > (rounds * 100).min(500) {
            (self.budget / 2).max(1)
        } else {
            (self.budget * 2).min(MAX_ROUNDS)
        };
        self.planes.clear();
        let mut touching = false;
        for constraint in &self.constraints {
            if constraint.impulse > 0.0 {
                touching = true;
                if constraint.impulse < f32::MAX {
                    self.planes.push(constraint.plane);
                }
            }
        }
        Ok(BodyMove {
            position: current,
            planes: &self.planes,
            touching,
        })
    }

    /// A move of at most `rounds` rounds that leaves the round budget as it
    /// is: a temporary character's, whose caller names the rounds (a
    /// `MoveTo`'s free spot passes 5, `0x7FF789C4A8A0`). Where it stops.
    pub fn move_fixed(
        &mut self,
        displacement: Vec3,
        rounds: u32,
    ) -> Result<Vec3, HullContactError> {
        Ok(self.move_rounds(displacement, 0.0, rounds)?.0)
    }

    /// The character move `0x7FF789CC9320`: up to `rounds` rounds (its
    /// request's `+0x2C`), each projecting the target onto the contact
    /// planes and moving there, until a round moves less than the skin
    /// ([`TOUCH`], the request's `+0x28`). Where it stops and the solver
    /// passes it took.
    fn move_rounds(
        &mut self,
        displacement: Vec3,
        dt: f32,
        rounds: u32,
    ) -> Result<(Vec3, u32), HullContactError> {
        let mut current = self.pose.position;
        let target = add(add(scale([0.0; 3], dt), current), displacement);
        let mut passes_total = 0;
        self.peers.clear();
        if self.character_collision {
            for &capsule in &self.peer_capsules {
                let geometry = StaticGeometry::Round {
                    shape: RoundShape::Capsule(capsule.world_capsule()),
                    mask: PEER_MASK,
                };
                let Ok(shape) = StaticShape::new(geometry, None, 0) else {
                    continue;
                };
                if let Some(fat) = shape.fat_bounds() {
                    self.peers
                        .push((fat, ProxyContact::new(&shape, self.category())));
                }
            }
        }
        for _ in 0..rounds {
            self.update_pairs();
            self.constraints.clear();
            let low = self.fat.low.map(f64::from);
            let high = self.fat.high.map(f64::from);
            let peers = self
                .peers
                .iter_mut()
                .filter(|(bounds, _)| overlaps(low, high, *bounds))
                .map(|(_, contact)| contact);
            for contact in peers.chain(self.contacts.iter_mut().map(|(_, contact)| contact)) {
                let sign = contact.normal_sign();
                let manifolds = contact.manifolds(self.pose)?;
                for (normal, points) in manifolds.iter() {
                    let normal = if sign > 0.0 {
                        normal
                    } else {
                        normal.map(|axis| -axis)
                    };
                    let deepest = points[1..]
                        .iter()
                        .fold(points[0].separation, |depth, point| {
                            minps(depth, point.separation)
                        });
                    let offset = dot(normal, current) - deepest;
                    self.constraints
                        .push(ContactPlane { normal, offset }.into());
                }
            }
            let (projected, passes) = project_target(target, &mut self.constraints);
            passes_total += passes;
            let moved = self.set_position(projected)?;
            let step = sub(moved, current);
            current = moved;
            if dot(step, step) < TOUCH * TOUCH {
                break;
            }
        }
        self.peers.clear();
        Ok((current, passes_total))
    }

    fn move_proxy(&mut self, bounds: ContactBounds) {
        if encloses(self.fat, bounds) && encloses(expanded(bounds, LOOSE), self.fat) {
            return;
        }
        self.fat = expanded(bounds, PROXY_MARGIN);
        self.proxy_moved = true;
    }

    fn update_pairs(&mut self) {
        // A switch change takes the switched-off shapes out and lets the
        // switched-on ones in, whether or not the proxy moved; a moving
        // shape's contact starts over where the shape stands now.
        let epoch = self.world.epoch();
        let switched = epoch != self.epoch;
        if !std::mem::take(&mut self.proxy_moved) && !switched {
            return;
        }
        if switched {
            self.epoch = epoch;
            let (world, pairs, category) = (&self.world, &mut self.pairs, self.filter.mask);
            self.contacts.retain_mut(|(id, contact)| {
                if !world.shape_enabled(*id) {
                    pairs.remove(id);
                    return false;
                }
                let shape = &world.shapes()[*id as usize];
                if shape.is_moving() {
                    *contact = ProxyContact::new(shape, category);
                }
                true
            });
        }
        let before = self.contacts.len();
        for id in self.world.query(self.fat) {
            let shape = &self.world.shapes()[id as usize];
            if self.filter.admits(shape.filter()) && self.pairs.insert(id) {
                self.contacts
                    .push((id, ProxyContact::new(shape, self.filter.mask)));
            }
        }
        let new = self.contacts.len() - before;
        if new != 0 {
            self.contacts[before..].reverse();
            self.contacts.rotate_right(new);
        }
    }

    fn set_position(&mut self, target: Vec3) -> Result<Vec3, HullContactError> {
        let swept = self.pose.swept_bounds(target);
        self.move_proxy(swept);
        self.update_pairs();
        let translation = sub(target, self.pose.position);
        let low = self.fat.low.map(f64::from);
        let high = self.fat.high.map(f64::from);
        self.contacts.retain(|(id, _)| {
            let bounds = self.world.shapes()[*id as usize].fat_bounds();
            let keep = bounds.is_some_and(|bounds| overlaps(low, high, bounds));
            if !keep {
                self.pairs.remove(id);
            }
            keep
        });
        let mut fraction = 1.0;
        if translation != [0.0; 3] {
            // Keep installed peers available to later rounds. Native
            // D102D0 refreshes the swept proxy and gathers new pairs at
            // D10594..D105DE before every cast; a slide may reach a peer
            // outside this round's bounds.
            let peers = self
                .peers
                .iter_mut()
                .filter(|(bounds, _)| overlaps(low, high, *bounds))
                .map(|(_, contact)| contact);
            for contact in peers.chain(self.contacts.iter_mut().map(|(_, contact)| contact)) {
                if let Some(candidate) = contact.cast(self.pose, swept, translation)? {
                    fraction = minps(fraction, candidate);
                }
            }
        }
        let moved = add(scale(translation, fraction), self.pose.position);
        if moved.into_iter().all(f32::is_finite) {
            self.teleport(moved);
        }
        Ok(self.pose.position)
    }
}

fn expanded(bounds: ContactBounds, margin: f32) -> ContactBounds {
    ContactBounds {
        low: sub(bounds.low, [margin; 3]),
        high: add(bounds.high, [margin; 3]),
    }
}

fn segment_bounds(a: Vec3, b: Vec3, reach: f32) -> ContactBounds {
    ContactBounds {
        low: std::array::from_fn(|k| minps(a[k], b[k]) - reach),
        high: std::array::from_fn(|k| maxps(a[k], b[k]) + reach),
    }
}

fn overlaps_segment(
    shape: &StaticShape,
    segment: [Vec3; 2],
    reach: f32,
    category: u16,
) -> Result<bool, HullContactError> {
    let [a, b] = shape
        .frame()
        .map_or(segment, |frame| segment.map(|point| frame.local(point)));
    let near = |vertices: &[Vec3]| {
        gjk(vertices, &[a, b], SimplexCache::EMPTY, None).map(|distance| distance.distance < reach)
    };
    let overlaps = match shape.geometry() {
        StaticGeometry::Mesh(mesh) => {
            let bounds = segment_bounds(a, b, reach);
            for id in mesh.query(bounds.low, bounds.high, category) {
                let triangle = mesh.triangle(id).expect("candidate from same mesh");
                if near(triangle.corners())? {
                    return Ok(true);
                }
            }
            false
        }
        StaticGeometry::Hull(hull) => near(&hull.vertices)?,
        StaticGeometry::Round {
            shape: RoundShape::Capsule(capsule),
            ..
        } => {
            let total = capsule.radius + reach;
            let u = sub(capsule.b, capsule.a);
            let v = sub(b, a);
            if !splat_tiny(dot(u, u)) && !splat_tiny(dot(v, v)) {
                let d = sub(capsule.a, a);
                dot(d, d) < total
            } else {
                let (first, second) = closest_parameters(capsule.a, capsule.b, a, b);
                let d = sub(second, first);
                dot(d, d) < total * total
            }
        }
        StaticGeometry::Round {
            shape: RoundShape::Sphere(sphere),
            ..
        } => {
            let axis = sub(b, a);
            let along = dot(sub(sphere.center, a), axis);
            let length = dot(axis, axis);
            let point =
                if along <= 0.0 || length.partial_cmp(&TINY) != Some(std::cmp::Ordering::Greater) {
                    a
                } else if length <= along {
                    b
                } else {
                    add(scale(axis, along / length), a)
                };
            let d = sub(sphere.center, point);
            let total = reach + sphere.radius;
            dot(d, d) < total * total
        }
    };
    Ok(overlaps)
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::{
        collision::cache::{Mesh, Triangle},
        contact::mesh::ContactMesh,
        contact::solver::clip_velocity,
    };

    fn room() -> Arc<ContactWorld> {
        let mesh = Mesh {
            vertices: vec![
                [-10.0, 0.0, -10.0],
                [-10.0, 0.0, 10.0],
                [10.0, 0.0, -10.0],
                [10.0, 0.0, 10.0],
                [-1.8, 0.0, -10.0],
                [-1.8, 4.0, -10.0],
                [-1.8, 0.0, 10.0],
                [-1.8, 4.0, 10.0],
                [-1.8, 0.0, 2.0],
                [-1.8, 4.0, 2.0],
                [10.0, 0.0, 2.0],
                [10.0, 4.0, 2.0],
                [3.0, 1.3, -2.0],
                [5.0, 1.3, -2.0],
                [3.0, 1.3, 2.0],
                [5.0, 1.3, 2.0],
            ],
            triangles: (0..16)
                .step_by(4)
                .flat_map(|first| {
                    [
                        Triangle {
                            corners: [first, first + 1, first + 2],
                            wings: [-1, first + 3, -1],
                            mask: 0x18,
                            surface: 0,
                            material: 0,
                        },
                        Triangle {
                            corners: [first + 3, first + 2, first + 1],
                            wings: [-1, first, -1],
                            mask: 0x18,
                            surface: 0,
                            material: 0,
                        },
                    ]
                })
                .collect(),
            nodes: Vec::new(),
            body: 1,
        };
        let geometry =
            StaticGeometry::Mesh(Arc::new(ContactMesh::new(mesh, [1.0; 3], 0x18).unwrap()));
        Arc::new(ContactWorld::new(vec![StaticShape::new(geometry, None, 0).unwrap()]).unwrap())
    }

    #[test]
    fn capsule_projects_to_floor_and_corner_and_checks_standing_clearance() {
        let pose = CapsulePose {
            position: [0.0, 0.1, 0.0],
            radius: 0.5,
            top: 1.0,
        };
        let mut body = CharacterBody::new(room(), pose, 0x18);
        let mut digest = Sha256::new();
        for input in [
            [-0.85, -0.15, 0.8],
            [-0.8, 0.0, 0.9],
            [-0.9, 0.0, 1.0],
            [0.0; 3],
            [0.5, 0.0, -0.6],
            [-0.75, 0.0, 0.8],
            [0.1, 0.25, -0.3],
            [0.1, -0.4, -0.3],
        ] {
            let result = body.move_capsule(input, 0.016).unwrap();
            for axis in result.position {
                digest.update(axis.to_le_bytes());
            }
            digest.update([u8::from(result.touching), result.planes.len() as u8]);
            for plane in result.planes {
                for axis in plane.normal.into_iter().chain([plane.offset]) {
                    digest.update(axis.to_le_bytes());
                }
            }
            for axis in clip_velocity(input, result.planes) {
                digest.update(axis.to_le_bytes());
            }
        }
        assert_eq!(
            format!("{:x}", digest.finalize()),
            "2ff511de4f4f90c94e11a261e6cf92577172eef72c9f606e99c5896336a4ccbf"
        );
        body.teleport([4.0, 0.0, 0.0]);
        assert!(!body.fits(0.5, 1.0).unwrap());
        assert!(body.try_resize(0.5, 0.55).unwrap());
        assert!(!body.try_resize(0.5, 1.0).unwrap());
        assert!(!body.fits(0.001, 1.0).unwrap());
    }

    #[test]
    fn high_speed_peer_capsules_block_straight_and_reenter_a_slide() {
        let world = Arc::new(ContactWorld::new(Vec::new()).unwrap());
        let pose = CapsulePose {
            position: [0.0; 3],
            radius: 0.5,
            top: 1.5,
        };
        // Swift Strike's authored 50 m/s at the 16 ms command tick:
        // 0.8 m in a single contact-solver move, not walking substeps.
        let dt = 0.016;
        let displacement = [50.0 * dt, 0.0, 0.0];
        let peer = |position| CapsulePose { position, ..pose };
        let mut straight = CharacterBody::new(Arc::clone(&world), pose, 0x08);
        straight.set_peers([peer([1.5, 0.0, 0.0])]);
        let stopped = straight.move_capsule(displacement, dt).unwrap();
        assert!(stopped.touching);
        // CC9320's two projection passes use n.x=0xbf7ffffe and
        // offset=0xbefffffe: x=0x3f0147b0 after the first impulse,
        // then x=0x3f0147ae after the second (delta=0x34000000).
        let peer_stop = f32::from_bits(0x3f01_47ae);
        assert_eq!(stopped.position, [peer_stop, 0.0, 0.0]);
        // CCAD50 clips with v - n * min(v.n, 0), not an ideal unit
        // axis. CD6970's float32 normal need not have magnitude exactly
        // one, so a head-on hit can retain a few velocity bits.
        assert_eq!(stopped.planes.len(), 1);
        let normal = stopped.planes[0].normal;
        // First cast x=0x3f028f5b gives each endpoint gap
        // 0x3f7d70a5; their sum is 0x3ffd70a5. The retained movement
        // normalization's seed/refinement are 0x3f014afd/0x3f014afc.
        assert_eq!(normal[0].to_bits(), 0xbf7f_fffe);
        assert_eq!(normal[1..], [0.0; 2]);
        let inward = 50.0 * normal[0];
        let remaining = 50.0 - normal[0] * inward;
        assert_eq!(
            clip_velocity([50.0, 0.0, 0.0], stopped.planes),
            [remaining, 0.0, 0.0]
        );

        // Scalar 22 disables peers during Swift Strike, but not the map.
        // Keep the installed capsule across the disable/enable cycle.
        let wall = quad(
            [
                [2.5, -1.0, 10.0],
                [2.5, 4.0, 10.0],
                [2.5, -1.0, -10.0],
                [2.5, 4.0, -10.0],
            ],
            0x18,
        );
        let static_world = Arc::new(ContactWorld::new(vec![wall]).unwrap());
        let mut driven = CharacterBody::new(static_world, pose, 0x08);
        driven.set_peers([peer([1.5, 0.0, 0.0])]);
        driven.set_character_collision(false);
        assert_eq!(
            driven.move_capsule(displacement, dt).unwrap().position,
            displacement
        );
        for _ in 0..2 {
            driven.move_capsule(displacement, dt).unwrap();
        }
        // CEDCF0's face separation includes radius + SKIN. CC9320
        // then projects to that plane with TOUCH slop toward the wall:
        // 2.5 - (0.5 + 0.01) + 0.005 = 0x3fff5c29 in binary32.
        let wall_stop = (2.5 - (pose.radius + SKIN)) + TOUCH;
        assert_eq!(driven.position(), [wall_stop, 0.0, 0.0]);
        driven.set_character_collision(true);
        driven.teleport(pose.position);
        let restored = driven.move_capsule(displacement, dt).unwrap();
        assert!(restored.touching);
        assert_eq!(restored.position, [peer_stop, 0.0, 0.0]);

        // The first capsule redirects +x motion toward +z. The second
        // bot's fat box starts at z = 1.22 - 0.5 - 0.1 = 0.62,
        // outside the original sweep's z <= 0.5 + 0.1 = 0.6.
        // Retiring it there loses it for all remaining slide rounds.
        let redirect = peer([1.0, 0.0, -0.6]);
        let bot_pose = CapsulePose {
            position: [0.45, 0.0, 1.22],
            ..pose
        };
        let bot = bot_pose;
        let swept = expanded(pose.swept_bounds(displacement), PROXY_MARGIN);
        assert!(!overlaps(
            swept.low.map(f64::from),
            swept.high.map(f64::from),
            expanded(bot_pose.bounds(), PROXY_MARGIN),
        ));
        for peers in [[redirect, bot], [bot, redirect]] {
            let mut body = CharacterBody::new(Arc::clone(&world), pose, 0x08);
            body.set_peers(peers);
            let moved = body.move_capsule(displacement, dt).unwrap();
            assert!(moved.touching);
            assert_eq!(moved.position[1], 0.0);
            assert!(moved.position[2] > 0.0, "{:?}", moved.position);
            // CC9320 returns the active planes from its last bounded
            // round; its TOUCH-sized stopping rule does not promise an
            // ideal radius-sum clearance to every capsule. Instead prove
            // that the previously excluded bot was discovered and now
            // blocks motion: only that bot can supply a -z plane here.
            // The redirecting capsule is at z=-0.6 and supplies +z.
            assert!(
                moved.planes.iter().any(|plane| plane.normal[2] < 0.0),
                "second bot did not constrain the slide: {:?}",
                moved.planes
            );
            // With the redirector alone, +z velocity points out of its
            // plane and CCAD50 leaves it unchanged. The reentered bot's
            // active plane must remove some of that inward velocity.
            assert!(
                clip_velocity([0.0, 0.0, 50.0], moved.planes)[2] < 50.0,
                "second bot did not block +z motion: {:?}",
                moved.planes
            );
        }
    }

    /// Two triangles over the corners `a b c d` (`a b c` and `d c b`), as
    /// one static mesh of `mask`.
    fn quad(corners: [Vec3; 4], mask: u16) -> StaticShape {
        let mesh = Mesh {
            vertices: corners.to_vec(),
            triangles: vec![
                Triangle {
                    corners: [0, 1, 2],
                    wings: [-1, 3, -1],
                    mask,
                    surface: 0,
                    material: 0,
                },
                Triangle {
                    corners: [3, 2, 1],
                    wings: [-1, 0, -1],
                    mask,
                    surface: 0,
                    material: 0,
                },
            ],
            nodes: Vec::new(),
            body: 1,
        };
        let geometry =
            StaticGeometry::Mesh(Arc::new(ContactMesh::new(mesh, [1.0; 3], mask).unwrap()));
        StaticShape::new(geometry, None, 0).unwrap()
    }

    /// The spawn rooms' paired team walls (`ContactWorld::with_switched`):
    /// two walls in one doorway, one stopping team 0's mover (mask 0x88)
    /// and one team 1's (0x90). A wall stops only its team's body, and only
    /// while its group is on; a body pressed against it walks on once it is
    /// switched off, though its pairs were made with the wall on.
    #[test]
    fn switched_team_walls_stop_their_team_only_while_on() {
        let floor = quad(
            [
                [-10.0, 0.0, -10.0],
                [-10.0, 0.0, 10.0],
                [10.0, 0.0, -10.0],
                [10.0, 0.0, 10.0],
            ],
            0x18,
        );
        // Facing -x, where the bodies come from.
        let wall = |mask| {
            vec![quad(
                [
                    [2.0, 0.0, 10.0],
                    [2.0, 4.0, 10.0],
                    [2.0, 0.0, -10.0],
                    [2.0, 4.0, -10.0],
                ],
                mask,
            )]
        };
        let world = Arc::new(
            ContactWorld::new(vec![floor])
                .unwrap()
                .with_switched(vec![wall(0x88), wall(0x90)])
                .unwrap(),
        );
        let pose = CapsulePose {
            position: [0.0, 0.1, 0.0],
            radius: 0.5,
            top: 1.0,
        };
        let walk = |body: &mut CharacterBody| {
            for _ in 0..8 {
                body.move_capsule([0.5, 0.0, 0.0], 0.016).unwrap();
            }
            body.position()[0]
        };
        let [team0, team1] = [0x08, 0x10];
        // Both off: everyone walks through the doorway.
        assert!(walk(&mut CharacterBody::new(Arc::clone(&world), pose, team0)) > 3.9);
        assert!(walk(&mut CharacterBody::new(Arc::clone(&world), pose, team1)) > 3.9);
        // Team 0's wall on: it stops at the wall, team 1 walks on.
        assert!(world.switch(0, true));
        assert!(!world.switch(0, true));
        let mut stopped = CharacterBody::new(Arc::clone(&world), pose, team0);
        let x = walk(&mut stopped);
        assert!(x > 1.4 && x < 1.5, "stopped at {x}");
        assert!(walk(&mut CharacterBody::new(Arc::clone(&world), pose, team1)) > 3.9);
        // Off again: the stopped body goes on.
        assert!(world.switch(0, false));
        assert!(walk(&mut stopped) > 3.9);
        assert!(!world.is_on(0) && !world.is_on(1));
    }
}
