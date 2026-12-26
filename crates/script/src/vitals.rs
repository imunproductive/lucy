//! A body's authoritative health, armour and shield pools.
//!
//! The damage and healing order follows the Python reference. Original-client
//! validation of the armour reduction and healing order remains open.
//!
//! A temporary pool (`STUStatescriptStateHealthPool` with `m_0E8A5C8E`,
//! Doomfist's The Best Defense `0DF3` st0, Wrecking Ball's Adaptive Shield
//! `1566` st6) takes damage before every other pool ("temporary HP first",
//! `RulesNotes.md` 137), heals never refill it, and a pool name
//! (`m_7BE02F89`) lets a ModifyHealth drain it alone ([`Vitals::drain_named`]).
//! Its record carries the flag in byte 16 (`STU_F9FBB994.m_0E8A5C8E`); the
//! client keeps no name: its named read (`Eval_STU_783B4CF0`
//! 0x7FF789BEFCC0 → component 51 slot 14 `0x7FF7894D0530`) sums every pool of
//! the kind.

use lucy_wire::entity::{
    ARMOUR_POOL, Component, HEALTH_POOL, POOLS, SHIELDS_POOL, pool, pool_component,
};

/// Native bot combat and the bot's graph share one pool authority.
pub type SharedVitals = std::sync::Arc<std::sync::Mutex<Vitals>>;

const ARMOUR_BLOCK: f64 = 5.0;
const DEATH_EPSILON: f64 = 1e-9;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(usize)]
pub enum PoolKind {
    Health = HEALTH_POOL,
    Armour = ARMOUR_POOL,
    Shields = SHIELDS_POOL,
}

/// The kinds of pool a health change reaches, by [`PoolKind`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolKinds(pub [bool; 3]);

impl PoolKinds {
    pub const ALL: Self = Self([true; 3]);
    pub const SHIELDS: Self = Self([false, false, true]);
}

/// The entity variables that hold an entity's pools: which pools (none:
/// all) and whether their maximum. The retail server writes them natively:
/// graphs read them and none writes one (a 104319 survey, refs report
/// `ShieldRegen.md`). #253 is the health the graphs read, #1732 and #1737
/// the HUD's current and maximum health.
///
/// #1764 is read once, by `0033` rid6 (`#1764e > 0`), which lets damage
/// (`0011.025`) restart the wait before shields regenerate. [INFERENCE] It
/// is the shields' maximum: damage restarts the wait of a body with shields
/// even while they are empty, so it isn't their current amount.
pub const HEALTH_VARIABLES: [(u32, Option<PoolKind>, bool); 4] = [
    (253, None, false),
    (1732, None, false),
    (1737, None, true),
    (1764, Some(PoolKind::Shields), true),
];

/// Which component51 records a native getter includes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HealthScope {
    /// Native `4CC080`/`4CC9B0`, or typed `4CFBA0`/`4D01F0`.
    Normal,
    /// Every live pool record, including temporary and excluded pools.
    All,
}

/// The three flag bytes actually serialized in a component51 pool record.
/// These are not inferred from similarly named statescript expressions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolFlags {
    pub temporary: bool,
    pub normal: bool,
    pub exclude_from_normal: bool,
}

impl Default for PoolFlags {
    fn default() -> Self {
        // Preserve the existing native `pool()` producer's byte16/17/18.
        Self {
            temporary: false,
            normal: true,
            exclude_from_normal: false,
        }
    }
}

impl PoolFlags {
    fn in_scope(self, scope: HealthScope) -> bool {
        scope == HealthScope::All || (self.normal && !self.exclude_from_normal)
    }
}

/// One immutable view of the authoritative pools, shared with foreign graphs.
/// Kinds remain distinct; a total is never substituted for kind0 health.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HealthSnapshot {
    normal: [[f64; 2]; 3],
    all: [[f64; 2]; 3],
}

impl HealthSnapshot {
    pub fn amount(&self, scope: HealthScope, kind: Option<PoolKind>, maximum: bool) -> f64 {
        let pools = match scope {
            HealthScope::Normal => &self.normal,
            HealthScope::All => &self.all,
        };
        let column = usize::from(maximum);
        match kind {
            Some(kind) => pools[kind as usize][column],
            None => pools.iter().map(|pool| pool[column]).sum(),
        }
    }
}

const DAMAGE_ORDER: [PoolKind; 3] = [PoolKind::Shields, PoolKind::Armour, PoolKind::Health];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Death {
    pub time: f64,
    pub frame: u32,
    pub killer: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Damage {
    pub dealt: f64,
    pub killed: bool,
    /// What it took from each named pool (`m_7BE02F89`), by name, in the
    /// order taken: what the shooter's `0012.025` names in `0624`
    /// (`crate::ultimate::dealt_message`).
    pub drained: Vec<(u64, f64)>,
}

#[derive(Debug, PartialEq)]
struct Pool {
    field: usize,
    id: u32,
    maximum: f64,
    current: f64,
    flags: PoolFlags,
    name: Option<u64>,
}

impl Pool {
    fn kind(&self) -> usize {
        self.field / POOLS
    }

    fn wire(&self) -> [u8; 20] {
        let mut bytes = pool(
            self.id,
            self.kind() as u32,
            self.maximum as f32,
            self.current as f32,
        );
        bytes[16] = u8::from(self.flags.temporary);
        bytes[17] = u8::from(self.flags.normal);
        bytes[18] = u8::from(self.flags.exclude_from_normal);
        bytes
    }
}

#[derive(Debug, PartialEq)]
pub struct Vitals {
    pools: Vec<Pool>,
    last_id: u32,
    used: u64,
    changed: u64,
    death: Option<Death>,
}

impl Vitals {
    pub fn new(health: f64, armour: f64, shields: f64) -> Self {
        Self::with_current_health(health, armour, shields, health)
    }

    pub(crate) fn with_current_health(
        health: f64,
        armour: f64,
        shields: f64,
        current: f64,
    ) -> Self {
        let mut vitals = Self::empty();
        let amounts = [health, armour, shields];
        for kind in DAMAGE_ORDER {
            let amount = amounts[kind as usize];
            if kind == PoolKind::Health || amount > 0.0 {
                let current = if kind == PoolKind::Health {
                    current
                } else {
                    amount
                };
                let _ = vitals.add_pool(kind, amount, current);
            }
        }
        vitals.clear_changed();
        vitals
    }

    pub fn empty() -> Self {
        Self {
            pools: Vec::new(),
            last_id: 0,
            used: 0,
            changed: 0,
            death: None,
        }
    }

    pub fn add_pool(&mut self, kind: PoolKind, maximum: f64, current: f64) -> Option<u32> {
        self.add_pool_with_flags(kind, maximum, current, PoolFlags::default(), None)
    }

    /// A temporary pool (see the module notes), named or not.
    pub fn add_temporary_pool(
        &mut self,
        kind: PoolKind,
        maximum: f64,
        current: f64,
        name: Option<u64>,
    ) -> Option<u32> {
        self.add_pool_with_flags(
            kind,
            maximum,
            current,
            PoolFlags {
                temporary: true,
                ..PoolFlags::default()
            },
            name,
        )
    }

    /// Register a pool with its actual native record flags, without deriving
    /// eligibility from its kind, name or temporary-damage ordering.
    pub fn add_pool_with_flags(
        &mut self,
        kind: PoolKind,
        maximum: f64,
        current: f64,
        flags: PoolFlags,
        name: Option<u64>,
    ) -> Option<u32> {
        if !(0.0..=f64::from(f32::MAX)).contains(&maximum) || !(0.0..=maximum).contains(&current) {
            return None;
        }
        let first = kind as usize * POOLS;
        let mut field = first;
        let mut index = self.pools.partition_point(|pool| pool.field < first);
        while self
            .pools
            .get(index)
            .is_some_and(|pool| pool.field == field)
        {
            field += 1;
            index += 1;
        }
        if field >= first + POOLS {
            return None;
        }
        let id = self.last_id.checked_add(1)?;
        self.pools.insert(
            index,
            Pool {
                field,
                id,
                maximum,
                current,
                flags,
                name,
            },
        );
        self.last_id = id;
        self.used |= 1 << field;
        self.changed |= 1 << field;
        Some(id)
    }

    /// Takes up to `amount` from the pools named `name`, first pool first;
    /// what it took.
    pub fn drain_named(&mut self, name: u64, amount: f64) -> f64 {
        if !amount.is_finite() || amount <= 0.0 {
            return 0.0;
        }
        let mut left = amount;
        for pool in self.pools.iter_mut().filter(|pool| pool.name == Some(name)) {
            let taken = left.min(pool.current);
            if taken > 0.0 {
                pool.current -= taken;
                self.changed |= 1 << pool.field;
                left -= taken;
            }
        }
        amount - left
    }

    /// Drain only this pool, without damage mitigation, death or credit.
    pub fn drain_pool(&mut self, id: u32, amount: f64) -> Option<f64> {
        let pool = self.pools.iter_mut().find(|pool| pool.id == id)?;
        if !amount.is_finite() || amount <= 0.0 {
            return Some(0.0);
        }
        let taken = amount.min(pool.current);
        if taken > 0.0 {
            pool.current -= taken;
            self.changed |= 1 << pool.field;
        }
        Some(taken)
    }

    pub fn pool_current(&self, id: u32) -> Option<f64> {
        self.pools
            .iter()
            .find(|pool| pool.id == id)
            .map(|pool| pool.current)
    }

    pub fn remove_pool(&mut self, id: u32) -> Option<f64> {
        let index = self.pools.iter().position(|pool| pool.id == id)?;
        let pool = self.pools.remove(index);
        self.changed |= 1 << pool.field;
        Some(pool.current)
    }

    pub fn total(&self) -> f64 {
        self.amount(None, false)
    }

    /// The [`HEALTH_VARIABLES`] with these pools' amounts.
    pub fn health_variables(&self) -> [(u32, f64); HEALTH_VARIABLES.len()] {
        HEALTH_VARIABLES.map(|(id, kind, maximum)| (id, self.amount(kind, maximum)))
    }

    pub fn maximum(&self) -> f64 {
        self.amount(None, true)
    }

    /// Whether the pools are below their maximum, as a statescript
    /// expression compares them (`<` within its epsilon): what the Biotic
    /// Rifle's hit filter asks of an ally (`health(#8) < max(#8)`).
    pub fn hurt(&self) -> bool {
        self.total() < self.maximum() - crate::expr::EPSILON
    }

    pub fn health_snapshot(&self) -> HealthSnapshot {
        let mut snapshot = HealthSnapshot::default();
        for pool in &self.pools {
            let kind = pool.kind();
            snapshot.all[kind][0] += pool.current;
            snapshot.all[kind][1] += pool.maximum;
            if pool.flags.in_scope(HealthScope::Normal) {
                snapshot.normal[kind][0] += pool.current;
                snapshot.normal[kind][1] += pool.maximum;
            }
        }
        snapshot
    }

    pub fn amount(&self, kind: Option<PoolKind>, maximum: bool) -> f64 {
        self.scoped_amount(HealthScope::All, kind, maximum)
    }

    pub fn scoped_amount(&self, scope: HealthScope, kind: Option<PoolKind>, maximum: bool) -> f64 {
        self.pools
            .iter()
            .filter(|pool| kind.is_none_or(|kind| pool.kind() == kind as usize))
            .filter(|pool| pool.flags.in_scope(scope))
            .map(|pool| if maximum { pool.maximum } else { pool.current })
            .sum()
    }

    pub fn death(&self) -> Option<Death> {
        self.death
    }

    /// Damage the kinds of pool `pools` names, taking at most `most` in all,
    /// without declaring the entity dead.
    fn take(&mut self, amount: f64, most: f64, pools: PoolKinds) -> Damage {
        if self.death.is_some() || !amount.is_finite() || amount <= 0.0 {
            return Damage::default();
        }
        let mut left = amount;
        let mut dealt = 0.0;
        let mut drained = Vec::new();
        let mut reduce_armour = true;
        'damage: for temporary in [true, false] {
            for kind in DAMAGE_ORDER {
                if !pools.0[kind as usize] {
                    continue;
                }
                for pool in self.pools.iter_mut().filter(|pool| {
                    pool.kind() == kind as usize && pool.flags.temporary == temporary
                }) {
                    if left <= 0.0 || dealt >= most {
                        break 'damage;
                    }
                    if pool.current == 0.0 {
                        continue;
                    }
                    if reduce_armour && kind == PoolKind::Armour {
                        left = (left - ARMOUR_BLOCK).max(left / 2.0);
                        reduce_armour = false;
                    }
                    let taken = left.min(pool.current).min(most - dealt);
                    if taken > 0.0 {
                        pool.current -= taken;
                        self.changed |= 1 << pool.field;
                        left -= taken;
                        dealt += taken;
                        if let Some(name) = pool.name {
                            drained.push((name, taken));
                        }
                    }
                }
            }
        }
        Damage {
            dealt,
            killed: false,
            drained,
        }
    }

    /// The floor an Unkillable state with `fraction` of the normal maximum
    /// holds the pools' total at: 1, or the fraction's share when more
    /// (`crate::vm` statuses notes).
    fn floor(&self, fraction: f64) -> f64 {
        (fraction * self.scoped_amount(HealthScope::Normal, None, true)).max(1.0)
    }

    /// Whether damage took the pools as low as that floor lets it.
    pub fn at_floor(&self, fraction: f64) -> bool {
        self.total() <= self.floor(fraction)
    }

    /// Damage to every pool, which kills when it leaves no health.
    pub fn damage(&mut self, amount: f64, source: Death) -> Damage {
        self.damage_pools(amount, source, PoolKinds::ALL)
    }

    fn damage_pools(&mut self, amount: f64, source: Death, pools: PoolKinds) -> Damage {
        let mut damage = self.take(amount, f64::INFINITY, pools);
        if damage.dealt > 0.0 && self.amount(Some(PoolKind::Health), false) <= DEATH_EPSILON {
            for pool in self
                .pools
                .iter_mut()
                .take_while(|pool| pool.kind() == HEALTH_POOL)
            {
                if pool.current > 0.0 {
                    pool.current = 0.0;
                    self.changed |= 1 << pool.field;
                }
            }
            self.death = Some(source);
            damage.killed = true;
        }
        damage
    }

    /// [`Self::damage`] to the kinds of pool `pools` names, or while an
    /// Unkillable state (`STU_61FE0F01`,
    /// [`crate::vm::BodyEffects::unkillable`]) holds the entity with
    /// `unkillable` its fraction, damage that can't take the pools' total
    /// below [`Self::floor`]: no death latches, and a total already at or
    /// below the floor takes nothing (the floor raises no health).
    pub fn damage_with_floor(
        &mut self,
        amount: f64,
        source: Death,
        unkillable: Option<f64>,
        pools: PoolKinds,
    ) -> Damage {
        match unkillable {
            Some(fraction) => {
                let most = (self.total() - self.floor(fraction)).max(0.0);
                self.take(amount, most, pools)
            }
            None => self.damage_pools(amount, source, pools),
        }
    }

    /// The native revive restores the body's permanent pools without replacing
    /// their ids. Temporary pools belong to the states that created them.
    pub fn revive(&mut self) {
        self.death = None;
        for pool in self.pools.iter_mut().filter(|pool| !pool.flags.temporary) {
            if pool.current != pool.maximum {
                pool.current = pool.maximum;
                self.changed |= 1 << pool.field;
            }
        }
    }

    pub fn heal(&mut self, amount: f64) -> f64 {
        self.heal_pools(amount, PoolKinds::ALL)
    }

    /// Heals the kinds of pool `pools` names: health, then armour, then
    /// shields (`RulesNotes.md` 137), never a temporary one. Returns what
    /// they took.
    pub fn heal_pools(&mut self, amount: f64, pools: PoolKinds) -> f64 {
        if self.death.is_some() || !amount.is_finite() || amount <= 0.0 {
            return 0.0;
        }
        let mut left = amount;
        for pool in self
            .pools
            .iter_mut()
            .filter(|pool| !pool.flags.temporary && pools.0[pool.kind()])
        {
            if left <= 0.0 {
                break;
            }
            let given = left.min(pool.maximum - pool.current);
            if given > 0.0 {
                pool.current += given;
                self.changed |= 1 << pool.field;
                left -= given;
            }
        }
        amount - left
    }

    pub fn component(&self) -> Component {
        pool_component(self.pools.iter().map(|pool| (pool.field, pool.wire())))
    }

    /// Include previously occupied slots so a replacement update still clears them.
    pub fn cumulative_component(&self) -> Component {
        self.encode(self.used)
    }

    pub fn has_changed(&self) -> bool {
        self.changed != 0
    }

    pub fn changed_component(&self) -> Option<Component> {
        self.has_changed().then(|| self.encode(self.changed))
    }

    pub fn clear_changed(&mut self) {
        self.changed = 0;
    }

    fn encode(&self, mut fields: u64) -> Component {
        pool_component(std::iter::from_fn(|| {
            if fields == 0 {
                return None;
            }
            let field = fields.trailing_zeros() as usize;
            fields &= fields - 1;
            let bytes = self
                .pools
                .binary_search_by_key(&field, |pool| pool.field)
                .map_or([0; 20], |index| self.pools[index].wire());
            Some((field, bytes))
        }))
    }
}

/// The component 51 record of a body with the given pools.
pub fn health(now: f32, most: f32, armour: f32, shields: f32) -> Component {
    Vitals::with_current_health(
        f64::from(most),
        f64::from(armour),
        f64::from(shields),
        f64::from(now),
    )
    .component()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucy_wire::entity::ComponentValue;

    const HIT: Death = Death {
        time: 12.0,
        frame: 1042,
        killer: 9,
    };

    #[test]
    fn snapshots_preserve_native_scope_kind_and_wire_flags() {
        let mut vitals = Vitals::empty();
        vitals.add_pool(PoolKind::Health, 200.0, 150.0).unwrap();
        vitals.add_pool(PoolKind::Armour, 50.0, 40.0).unwrap();
        vitals.add_pool(PoolKind::Shields, 25.0, 10.0).unwrap();
        let temporary = vitals
            .add_pool_with_flags(
                PoolKind::Shields,
                750.0,
                600.0,
                PoolFlags {
                    temporary: true,
                    normal: false,
                    exclude_from_normal: false,
                },
                None,
            )
            .unwrap();
        let excluded = vitals
            .add_pool_with_flags(
                PoolKind::Health,
                10.0,
                7.0,
                PoolFlags {
                    temporary: false,
                    normal: true,
                    exclude_from_normal: true,
                },
                None,
            )
            .unwrap();
        let snapshot = vitals.health_snapshot();
        for (scope, totals, health, shields) in [
            (
                HealthScope::Normal,
                [200.0, 275.0],
                [150.0, 200.0],
                [10.0, 25.0],
            ),
            (
                HealthScope::All,
                [807.0, 1035.0],
                [157.0, 210.0],
                [610.0, 775.0],
            ),
        ] {
            for maximum in [false, true] {
                let column = usize::from(maximum);
                for (kind, expected) in [
                    (None, totals[column]),
                    (Some(PoolKind::Health), health[column]),
                    (Some(PoolKind::Armour), [40.0, 50.0][column]),
                    (Some(PoolKind::Shields), shields[column]),
                ] {
                    assert_eq!(snapshot.amount(scope, kind, maximum), expected);
                    assert_eq!(vitals.scoped_amount(scope, kind, maximum), expected);
                }
            }
        }
        let flags = |id| {
            let record = vitals
                .pools
                .iter()
                .find(|pool| pool.id == id)
                .unwrap()
                .wire();
            [record[16], record[17], record[18]]
        };
        assert_eq!(flags(temporary), [1, 0, 0]);
        assert_eq!(flags(excluded), [0, 1, 1]);
    }

    #[test]
    fn normal_eligibility_is_not_inferred_from_temporary_damage_ordering() {
        let mut vitals = Vitals::empty();
        vitals
            .add_pool_with_flags(
                PoolKind::Shields,
                75.0,
                30.0,
                PoolFlags {
                    temporary: true,
                    normal: true,
                    exclude_from_normal: false,
                },
                None,
            )
            .unwrap();
        assert_eq!(vitals.scoped_amount(HealthScope::Normal, None, false), 30.0);
        assert_eq!(
            vitals
                .health_snapshot()
                .amount(HealthScope::Normal, None, true),
            75.0
        );
    }

    #[test]
    fn a_health_snapshot_does_not_change_when_its_authoritative_pools_change() {
        let mut vitals = Vitals::empty();
        let health = vitals.add_pool(PoolKind::Health, 200.0, 150.0).unwrap();
        let shields = vitals.add_pool(PoolKind::Shields, 50.0, 25.0).unwrap();
        let snapshot = vitals.health_snapshot();
        assert_eq!(vitals.drain_pool(health, 20.0), Some(20.0));
        assert_eq!(vitals.remove_pool(shields), Some(25.0));
        assert_eq!(snapshot.amount(HealthScope::All, None, false), 175.0);
        assert_eq!(
            snapshot.amount(HealthScope::Normal, Some(PoolKind::Shields), true),
            50.0
        );
        assert_eq!(
            vitals
                .health_snapshot()
                .amount(HealthScope::All, None, false),
            130.0
        );
        let empty = Vitals::empty().health_snapshot();
        for scope in [HealthScope::Normal, HealthScope::All] {
            for kind in [
                None,
                Some(PoolKind::Health),
                Some(PoolKind::Armour),
                Some(PoolKind::Shields),
            ] {
                assert_eq!(empty.amount(scope, kind, false), 0.0);
                assert_eq!(empty.amount(scope, kind, true), 0.0);
            }
        }
    }

    #[test]
    fn shield_armour_health_order_and_partial_updates_match_reference() {
        let mut vitals = Vitals::new(200.0, 50.0, 25.0);
        let currents = |vitals: &Vitals| {
            [PoolKind::Health, PoolKind::Armour, PoolKind::Shields]
                .map(|kind| vitals.amount(Some(kind), false))
        };
        assert_eq!(vitals.component(), health(200.0, 200.0, 50.0, 25.0));
        assert_eq!(vitals.damage(30.0, HIT).dealt, 27.5);
        assert_eq!(currents(&vitals), [200.0, 47.5, 0.0]);
        let changed = vitals.changed_component().unwrap();
        assert_eq!(changed.fields[0], None);
        assert_eq!(
            changed.fields[POOLS],
            Some(ComponentValue::Blob20(pool(2, 1, 50.0, 47.5)))
        );
        assert_eq!(
            changed.fields[2 * POOLS],
            Some(ComponentValue::Blob20(pool(1, 2, 25.0, 0.0)))
        );
        vitals.clear_changed();
        assert!(vitals.changed_component().is_none());
        assert_eq!(vitals.damage(100.0, HIT).dealt, 95.0);
        assert_eq!(currents(&vitals), [152.5, 0.0, 0.0]);
        assert_eq!(vitals.heal(49.0), 49.0);
        assert_eq!(currents(&vitals), [200.0, 1.5, 0.0]);
        // A heal of the shields alone (`0033`'s regeneration) passes the
        // injured armour, and takes no more than they lack.
        let shields = PoolKinds::SHIELDS;
        assert_eq!(vitals.heal_pools(5.0, shields), 5.0);
        assert_eq!(currents(&vitals), [200.0, 1.5, 5.0]);
        assert_eq!(vitals.heal_pools(1000.0, shields), 20.0);
        assert_eq!(currents(&vitals), [200.0, 1.5, 25.0]);
        assert_eq!(vitals.heal(1000.0), 48.5);
        assert_eq!(vitals.total(), vitals.maximum());
    }

    #[test]
    fn lethal_transition_keeps_original_attribution_and_stops_healing() {
        let mut vitals = Vitals::new(10.0, 0.0, 0.0);
        assert_eq!(
            vitals.damage(10.0 - DEATH_EPSILON / 2.0, HIT),
            Damage {
                dealt: 10.0 - DEATH_EPSILON / 2.0,
                killed: true,
                drained: Vec::new(),
            }
        );
        assert_eq!(vitals.total(), 0.0);
        assert_eq!(vitals.death(), Some(HIT));
        assert_eq!(
            vitals.damage(100.0, Death { killer: 50, ..HIT }),
            Damage::default()
        );
        assert_eq!(vitals.heal(50.0), 0.0);
        assert_eq!(
            vitals.changed_component().unwrap().fields[0],
            Some(ComponentValue::Blob20(pool(1, 0, 10.0, 0.0)))
        );
        vitals.clear_changed();
        vitals.revive();
        assert_eq!(vitals.death(), None);
        assert_eq!(vitals.total(), 10.0);
        assert_eq!(vitals.component(), Vitals::new(10.0, 0.0, 0.0).component());
        assert_eq!(
            vitals.changed_component().unwrap().fields[0],
            Some(ComponentValue::Blob20(pool(1, 0, 10.0, 10.0)))
        );
        let next = Death { killer: 50, ..HIT };
        assert!(vitals.damage(10.0, next).killed);
        assert_eq!(vitals.death(), Some(next));
    }

    #[test]
    fn pool_removal_survives_cumulative_delivery_and_reuse_gets_a_new_id() {
        let mut vitals = Vitals::new(200.0, 0.0, 0.0);
        let field = SHIELDS_POOL * POOLS;
        assert!(!vitals.has_changed());
        assert_eq!(vitals.cumulative_component(), vitals.component());
        let old = vitals.add_pool(PoolKind::Shields, 40.0, 40.0).unwrap();
        assert_eq!(old, 2);
        assert_eq!(vitals.damage(40.0, HIT).dealt, 40.0);
        assert_eq!(vitals.pool_current(old), Some(0.0));
        assert_eq!(vitals.amount(Some(PoolKind::Shields), true), 40.0);
        assert_eq!(
            vitals.changed_component().unwrap().fields[field],
            Some(ComponentValue::Blob20(pool(
                old,
                SHIELDS_POOL as u32,
                40.0,
                0.0
            )))
        );

        vitals.clear_changed();
        assert_eq!(vitals.remove_pool(old), Some(0.0));
        assert_eq!(vitals.pool_current(old), None);
        assert_eq!(vitals.component().fields[field], None);
        assert_eq!(
            vitals.changed_component().unwrap().fields[field],
            Some(ComponentValue::Blob20([0; 20]))
        );
        vitals.clear_changed();
        let cumulative = vitals.cumulative_component();
        assert_eq!(
            cumulative.fields[field],
            Some(ComponentValue::Blob20([0; 20]))
        );
        assert_eq!(cumulative.fields[field + 1], None);

        let fresh = vitals.add_pool(PoolKind::Shields, 20.0, 10.0).unwrap();
        assert_eq!(fresh, 3);
        assert_eq!(vitals.remove_pool(old), None);
        assert_eq!(vitals.pool_current(fresh), Some(10.0));
        assert_eq!(vitals.cumulative_component(), vitals.component());
    }

    #[test]
    fn pool_limits_reject_invalid_values_full_kinds_and_id_wrap() {
        let mut vitals = Vitals::empty();
        for (maximum, current) in [
            (f64::NAN, 0.0),
            (f64::INFINITY, 1.0),
            (f64::MAX, 1.0),
            (-1.0, 0.0),
            (1.0, f64::NEG_INFINITY),
            (1.0, f64::NAN),
            (1.0, 2.0),
        ] {
            assert_eq!(vitals.add_pool(PoolKind::Health, maximum, current), None);
        }
        assert!(!vitals.has_changed());
        for slot in 0..POOLS {
            assert_eq!(
                vitals.add_pool(PoolKind::Health, 10.0, 10.0),
                Some(slot as u32 + 1)
            );
        }
        assert_eq!(vitals.add_pool(PoolKind::Health, 10.0, 10.0), None);
        vitals.last_id = u32::MAX - 1;
        assert_eq!(
            vitals.add_pool(PoolKind::Armour, 10.0, 10.0),
            Some(u32::MAX)
        );
        assert_eq!(vitals.add_pool(PoolKind::Shields, 10.0, 10.0), None);
        assert_eq!(vitals.total(), 170.0);
        assert_eq!(
            Vitals::new(0.0, 0.0, 0.0).component(),
            health(0.0, 0.0, 0.0, 0.0)
        );
    }

    #[test]
    fn same_kind_pools_damage_and_heal_in_slot_order() {
        let mut vitals = Vitals::new(200.0, 10.0, 0.0);
        let extra_armour = vitals.add_pool(PoolKind::Armour, 30.0, 30.0).unwrap();
        assert_eq!(vitals.damage(f64::INFINITY, HIT), Damage::default());
        assert_eq!(vitals.heal(f64::NAN), 0.0);
        assert_eq!(vitals.damage(30.0, HIT).dealt, 25.0);
        assert_eq!(vitals.pool_current(1), Some(0.0));
        assert_eq!(vitals.pool_current(extra_armour), Some(15.0));
        assert_eq!(vitals.heal(11.0), 11.0);
        assert_eq!(vitals.pool_current(1), Some(10.0));
        assert_eq!(vitals.pool_current(extra_armour), Some(16.0));
    }

    #[test]
    fn handle_decay_takes_only_the_named_grant_without_damage() {
        let mut vitals = Vitals::new(200.0, 0.0, 0.0);
        let first = vitals
            .add_temporary_pool(PoolKind::Shields, 100.0, 100.0, None)
            .unwrap();
        let second = vitals
            .add_temporary_pool(PoolKind::Shields, 50.0, 50.0, None)
            .unwrap();
        assert_eq!(vitals.drain_pool(first, 40.0), Some(40.0));
        assert_eq!(vitals.drain_pool(first, 90.0), Some(60.0));
        assert_eq!(vitals.drain_pool(first, 90.0), Some(0.0));
        assert_eq!(vitals.pool_current(second), Some(50.0));
        assert_eq!(vitals.total(), 250.0);
        assert!(vitals.death.is_none());
        assert_eq!(vitals.drain_pool(u32::MAX, 1.0), None);
    }

    /// Damage takes a temporary pool first, and names what it took from a
    /// named one (Wrecking Ball's Adaptive Shield `1566` st6, `3EBB.01C`)
    /// for the shooter's `0624`; an unnamed pool goes unnamed.
    #[test]
    fn damage_names_what_it_takes_from_named_pools() {
        const ADAPTIVE: u64 = 0x0d80_0000_0000_3ebb;
        let mut vitals = Vitals::new(200.0, 0.0, 0.0);
        vitals
            .add_temporary_pool(PoolKind::Shields, 30.0, 30.0, None)
            .unwrap();
        vitals
            .add_temporary_pool(PoolKind::Shields, 50.0, 50.0, Some(ADAPTIVE))
            .unwrap();
        let damage = vitals.damage(100.0, HIT);
        assert_eq!(damage.dealt, 100.0);
        assert_eq!(damage.drained, [(ADAPTIVE, 50.0)]);
        assert_eq!(vitals.damage(10.0, HIT).drained, []);
        // Revival restores the same permanent pool, not the temporary
        // shields owned by the graph's health states.
        assert!(vitals.damage(10_000.0, HIT).killed);
        vitals.revive();
        assert_eq!(vitals.total(), 200.0);
        assert_eq!(vitals.pool_current(1), Some(200.0));
        assert_eq!(vitals.pool_current(2), Some(0.0));
        assert_eq!(vitals.pool_current(3), Some(0.0));
    }

    /// EMP's damage to a body reaches its shields alone, temporary ones
    /// first: health and armour stay whole and nobody dies, also under an
    /// Unkillable state. A body without shields takes nothing.
    #[test]
    fn damage_to_the_shields_leaves_health_and_armour() {
        let emptied = |mut vitals: Vitals, unkillable| {
            let damage = vitals.damage_with_floor(10_000.0, HIT, unkillable, PoolKinds::SHIELDS);
            assert!(!damage.killed);
            assert_eq!(vitals.death(), None);
            let left = [PoolKind::Health, PoolKind::Armour, PoolKind::Shields]
                .map(|kind| vitals.amount(Some(kind), false));
            (damage.dealt, left)
        };
        for unkillable in [None, Some(0.0)] {
            // Roadhog, a hero with armour, Zenyatta.
            for (pools, dealt, left) in [
                ([600.0, 0.0, 0.0], 0.0, [600.0, 0.0, 0.0]),
                ([300.0, 200.0, 0.0], 0.0, [300.0, 200.0, 0.0]),
                ([50.0, 0.0, 150.0], 150.0, [50.0, 0.0, 0.0]),
            ] {
                let [health, armour, shields] = pools;
                let vitals = Vitals::new(health, armour, shields);
                assert_eq!(emptied(vitals, unkillable), (dealt, left));
            }
            // Sound Barrier's temporary 750 over health, armour and shields.
            let mut vitals = Vitals::new(200.0, 50.0, 25.0);
            vitals
                .add_temporary_pool(PoolKind::Shields, 750.0, 700.0, None)
                .unwrap();
            assert_eq!(emptied(vitals, unkillable), (725.0, [200.0, 50.0, 0.0]));
        }
    }

    /// An Unkillable state's floor (`STU_61FE0F01`): Brigitte's barrier
    /// `0EE4` rid0 tests its total `== 1.0` once emptied, and regenerates
    /// from there (rid38); without the state the same pool dies at zero.
    #[test]
    fn a_floor_stops_damage_without_a_death_and_the_pool_regenerates() {
        let mut vitals = Vitals::empty();
        let id = vitals.add_pool(PoolKind::Health, 200.0, 175.0).unwrap();
        assert_eq!(id, 1);
        // No fraction (Brigitte's, Sigma's): the floor is 1.
        let damage = vitals.damage_with_floor(250.0, HIT, Some(0.0), PoolKinds::ALL);
        assert_eq!(damage.dealt, 174.0);
        assert!(!damage.killed);
        assert_eq!(vitals.death(), None);
        assert_eq!(vitals.pool_current(id), Some(1.0));
        // At the floor nothing more is taken.
        assert_eq!(
            vitals.damage_with_floor(10.0, HIT, Some(0.0), PoolKinds::ALL),
            Damage::default()
        );
        assert_eq!(vitals.heal(40.0), 40.0);
        assert_eq!(vitals.pool_current(id), Some(41.0));
        assert_eq!(
            vitals.changed_component().unwrap().fields[0],
            Some(ComponentValue::Blob20(pool(id, 0, 200.0, 41.0)))
        );
        // Baptiste's fraction 0.1 of the normal maximum 200: the floor is
        // 20, so 30 takes 41 - 20.
        assert_eq!(
            vitals
                .damage_with_floor(30.0, HIT, Some(0.1), PoolKinds::ALL)
                .dealt,
            21.0
        );
        assert_eq!(vitals.pool_current(id), Some(20.0));
        // Without the state: the native death and its attribution.
        assert!(
            vitals
                .damage_with_floor(40.0, HIT, None, PoolKinds::ALL)
                .killed
        );
        assert_eq!(vitals.death(), Some(HIT));
        assert_eq!(vitals.heal(40.0), 0.0);
    }
}
