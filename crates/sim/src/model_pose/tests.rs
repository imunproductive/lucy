//! Game-install fixtures of the native pose chain on the derived pose pack.

use super::{
    body::{NATIVE_SWITCHES, PACK, PoseCatalog},
    eval::{Evaluator, Inputs},
};

const REINHARDT_BODY: u64 = 0x0400_0000_0000_0024;

fn catalog() -> PoseCatalog {
    PoseCatalog::load(lucy_testkit::runtime_dir().join("data").join(PACK)).unwrap()
}

#[test]
#[ignore = "requires a derived 104319 pose pack"]
fn explore_reinhardt_default_program() {
    let catalog = catalog();
    let pose = catalog.body(REINHARDT_BODY).unwrap();
    let compiled = pose.set.compiled.as_ref().unwrap();
    let cells: Vec<_> = compiled.parameters.iter().map(|_| Some(0)).collect();
    let mut evaluator = Evaluator::new(compiled.skeleton.bones.len());
    let inputs = Inputs {
        parameters: &cells,
        catalog: &catalog.catalog,
    };
    let composed = evaluator
        .evaluate(&pose.set, &inputs, NATIVE_SWITCHES)
        .unwrap()
        .to_vec();
    println!("ops {:?}", evaluator.stream().ops());
    println!("bones {:?}", compiled.skeleton.bones);
    println!("root {:?}", composed[0]);
    println!("node140 {:?}", composed[1]);
}
