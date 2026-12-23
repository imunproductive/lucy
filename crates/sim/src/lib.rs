//! The match simulation for retail build 104319: bodies, bots, combat, projectiles and replication.

#![forbid(unsafe_code)]

pub mod ai;
pub mod announcer;
pub mod body;
pub mod body_script;
pub mod bot_animation;
pub mod bot_script;
pub mod bots;
pub mod combat;
pub mod controller;
pub mod door_animation;
pub mod egress;
pub mod hitboxes;
pub mod hitscan;
pub mod idle_animation;
pub mod instance;
pub mod map_areas;
pub mod match_flow;
pub mod messages;
pub mod mode_graph_values;
pub mod mode_rules_data;
pub mod mode_script;
pub mod mode_view;
pub mod model_pose;
pub mod navigate;
pub mod notices;
pub mod objective_data;
pub mod objectives;
pub mod others;
pub mod path_follower;
pub mod placed_script;
mod placement;
mod placement_regions;
pub mod pools;
pub mod projectile_flight;
pub mod projectile_wire;
pub mod projectiles;
pub mod replication;
pub mod scene;
pub mod scene_assets;
pub mod spawn_geometry;
pub mod spawned;
pub mod voice_lines;
pub mod weapon_spread;
pub mod wheel;
pub mod workshop;
