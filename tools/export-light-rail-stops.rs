#[path = "../src/api/rail_data.rs"]
#[allow(dead_code)]
mod rail_data;

fn main() {
    for route in rail_data::LIGHT_RAIL_ROUTES {
        for direction in route.directions {
            let key = format!("LRT|{}|{}|", route.route, direction.direction);
            for stop in rail_data::light_rail_stops_on_route(route.route, direction.direction) {
                println!("{key}\t{}\t{}", stop.lat, stop.lon);
            }
        }
    }
}
