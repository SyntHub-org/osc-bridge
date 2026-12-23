use super::common::{self, Device, Mode};
use super::*;

fn warnings_of(name: &str) -> Vec<Warning> {
    let mut run = Run::start(job(name), Device::v15()).unwrap();
    run.second_consent();
    run.consents[1].warnings.clone()
}

/// The image written for `name`, of the length and sum the web page of M-Flasher gives.
fn written(name: &str, expected: (usize, &str)) {
    let mut run = Run::start(job(name), Device::v15()).unwrap();
    run.full();
    assert_eq!(
        package_sum(&run.device.received[1]),
        image(expected),
        "{name}"
    );
}

#[test]
fn a_package_of_the_same_model_with_the_same_layout_warns_of_nothing() {
    assert_eq!(warnings_of("plain"), Vec::new());
}

#[test]
fn a_package_of_another_model_is_warned_of() {
    assert_eq!(
        warnings_of("mini"),
        [Warning::OtherModel {
            package: "MiniFM".into(),
            in_place: "FM-1".into()
        }]
    );
    written(
        "mini",
        (
            21504,
            "6be63834646d03768c7c09fa5e99c1f3190838a0c87a65490e513a9cc2f4260c",
        ),
    );
}

#[test]
fn data_kept_elsewhere_by_the_new_firmware_is_warned_of() {
    assert_eq!(warnings_of("elsewhere"), [Warning::DataElsewhere]);
    written(
        "elsewhere",
        (
            21504,
            "d8b31ec3d541d9a88d62f7c332718ca87af4b742da2f975c9a8d94cb17c5ca1a",
        ),
    );
}

#[test]
fn a_resource_not_written_is_named_with_its_reason() {
    for (name, why, expected) in [
        (
            "resource-unplaced",
            NotWritten::NoAddress,
            "d49689a1db9fc7e91be2eb833ea9080a34bb0b459a5190759731a73df12a0507",
        ),
        (
            "resource-inside",
            NotWritten::InsideFirmware,
            "16afa3be3ad60d12f849000b832060195e72080c0a9f1c1835f37b07ab52607b",
        ),
    ] {
        assert_eq!(
            warnings_of(name),
            [Warning::ResourceNotWritten {
                name: "wave".into(),
                why
            }]
        );
        written(name, (21504, expected));
    }
}

/// Installs the plain firmware with `region` declared and `resources` added, on `device`.
fn installed_with(
    region: Option<(&str, u32, u32)>,
    resources: &[common::Resource],
    device: Device,
) -> (Vec<Warning>, Vec<u8>) {
    let package = common::package_with(&common::package("plain"), "FM-1_023", region, resources);
    let listed = admitted_with(&[(package.clone(), "FM-1_967")]);
    let mut run = Run::start_listed(&listed, job_of(package, "FM-1"), device).unwrap();
    let end = run.full();
    assert!(matches!(end, End::Done { .. }), "{end:?}");
    (run.consents[1].warnings.clone(), run.device.memory)
}

fn not_written(why: NotWritten) -> Warning {
    Warning::ResourceNotWritten {
        name: "wave".into(),
        why,
    }
}

#[test]
fn a_resource_that_cannot_go_where_it_says_is_left_out_with_its_reason() {
    for (address, length, why) in [
        (0x93000, 0x800, NotWritten::NotWholeSectors),
        (0xFF000, 0x2000, NotWritten::PastMemory),
        (0x1000, 0x1000, NotWritten::InBootArea),
        (0x93100, 0x1000, NotWritten::NotOnSector),
        (0x50000, 0x1000, NotWritten::OutsideDataRegions),
        // across the end of a declared region
        (0x96000, 0x2000, NotWritten::OutsideDataRegions),
    ] {
        let resources = [("wave", address, vec![0x5A; length])];
        let (warnings, memory) = installed_with(None, &resources, Device::v15());
        assert_eq!(warnings, [not_written(why.clone())], "{why:?}");
        let from = address as usize;
        let to = (from + length).min(memory.len());
        assert_eq!(memory[from..to], common::memory_v15()[from..to], "{why:?}");
    }
}

#[test]
fn a_resource_that_overlaps_another_is_left_out_with_the_name_of_the_other() {
    let resources = [
        ("first", 0x94000, vec![0x11; 0x2000]),
        ("wave", 0x95000, vec![0x5A; 0x1000]),
    ];
    let (warnings, memory) = installed_with(None, &resources, Device::v15());
    assert!(
        warnings.contains(&not_written(NotWritten::Overlaps {
            other: "first".into()
        })),
        "{warnings:?}"
    );
    assert_eq!(memory[0x94000..0x96000], [0x11; 0x2000]);
}

#[test]
fn a_resource_over_the_factory_data_of_the_device_is_left_out() {
    let mut calibrated = Device::v15();
    common::calibrate(&mut calibrated.memory);
    // the calibration of a device that carries one, and the key area of every device
    for (region, device) in [
        (("USRTRIM", 0xC1000, 0x1000), calibrated),
        (("KEYS", 0xFF000, 0x1000), Device::v15()),
    ] {
        let (address, before) = (region.1 as usize, device.memory.clone());
        let resources = [("wave", region.1, vec![0x5A; 0x1000])];
        let (warnings, memory) = installed_with(Some(region), &resources, device);
        assert!(
            warnings.contains(&not_written(NotWritten::FactoryData)),
            "{warnings:?}"
        );
        assert_eq!(
            memory[address..address + 0x1000],
            before[address..address + 0x1000]
        );
    }
}

#[test]
fn a_resource_where_a_device_without_calibration_has_none_is_written() {
    let resources = [("wave", 0xC1000, vec![0x5A; 0x1000])];
    let region = Some(("USRTRIM", 0xC1000, 0x1000));
    let (warnings, memory) = installed_with(region, &resources, Device::v15());
    assert!(
        !warnings
            .iter()
            .any(|w| matches!(w, Warning::ResourceNotWritten { .. })),
        "{warnings:?}"
    );
    assert_eq!(memory[0xC1000..0xC2000], [0x5A; 0x1000]);
}

#[test]
fn a_copy_put_back_leaves_the_calibration_of_the_device() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.full();
    let copy = run.copy.unwrap();
    let mut device = run.device;
    device.mode = Mode::Program("FM-1_967".into());
    common::calibrate(&mut device.memory);
    device.memory[0xC1300] = 0x42;
    // a difference past the calibration, so that the image covers it
    device.memory[0xEA000] ^= 0xFF;
    let kept = device.memory[0xC1000..0xC2000].to_vec();
    device.after_write = "FM-1_015".into();
    let mut run = Run::start(Job::Return { copy }, device).unwrap();
    assert!(matches!(run.full(), End::Done { .. }));
    assert_eq!(run.device.memory[0xC1000..0xC2000], kept);
}

#[test]
fn a_resource_that_replaces_sectors_is_named_with_its_ranges_and_areas() {
    assert_eq!(
        warnings_of("resource-replaces"),
        [Warning::ResourceReplaces {
            name: "bank".into(),
            ranges: vec![(0x93000, 0x95000)],
            areas: vec![Area::Settings]
        }]
    );
    written(
        "resource-replaces",
        (
            611_328,
            "98aadd95f497afea81e8c943abd74a3a3367981f2c1ed65250cc3da48e0e1603",
        ),
    );
}

#[test]
fn the_loader_of_a_copy_that_differs_from_the_devices_is_warned_of_and_left() {
    let mut install = Run::start(job("plain"), Device::v15()).unwrap();
    install.full();
    let copy = install.copy.unwrap();
    let mut device = install.device;
    device.mode = Mode::Program("FM-1_967".into());
    device.memory[0x3000] ^= 0xFF;
    let here = device.memory[0x3000];
    device.after_write = "FM-1_015".into();
    device.received.clear();
    let mut run = Run::start(Job::Return { copy }, device).unwrap();
    run.full();
    assert_eq!(run.consents[1].warnings, [Warning::LoaderNotRestored]);
    assert_eq!(run.device.received[1][0x400 + 0x3000], here);
}
