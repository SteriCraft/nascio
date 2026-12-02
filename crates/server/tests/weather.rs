//! The weather (spec §4.7) travels in `WorldSky`: the client rebuilds exactly the server's
//! model, and the calibration cache is read back while its inputs do not change.

use nascio_protocol::sky::{WEATHER_CACHE, WorldSky};
use nascio_server::horizon::world_sky;
use nascio_voxel::{GenConfig, Terrain};
use nascio_worldgen::config::{Scale, WorldConfig};
use nascio_worldgen::generate::generate_full;

#[test]
fn client_weather_is_the_servers() {
    let world = generate_full(&WorldConfig::new(42, Scale::TwentyFifth))
        .expect("world")
        .world;
    let terrain = Terrain::from_world(&world, GenConfig::standard().voxel).unwrap();
    let dir = std::env::temp_dir().join(format!("nascio-weather-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);

    let first = world_sky(&world, &terrain, Some(&dir)).unwrap();
    assert!(dir.join(WEATHER_CACHE).exists(), "calibration cached");
    let again = world_sky(&world, &terrain, Some(&dir)).unwrap();
    assert_eq!(first, again, "the cache gives the same sky");
    let uncached = world_sky(&world, &terrain, None).unwrap();
    assert_eq!(first, uncached, "the cache gives the computed calibration");

    // Other settings: the cache is not reused.
    let mut other = world.clone();
    other.config.weather.noise_weight = 0.5;
    let changed = world_sky(&other, &terrain, Some(&dir)).unwrap();
    assert_ne!(first, changed);

    // The client's model, from the bytes, against one built on the server's side.
    let sky = WorldSky::decompress(&first).unwrap();
    let client = sky.weather_model().unwrap();
    let server = sky.weather.model(&sky.world, &sky.climate).unwrap();
    assert_eq!(client.key, world.config.seed.weather_key());
    for k in 0..50 {
        let t = 100.0 + k as f64 * 0.37;
        let (x, z) = (k as f64 * 1_999.0, k as f64 * 2_003.0);
        assert_eq!(client.point(t, x, z), server.point(t, x, z));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
