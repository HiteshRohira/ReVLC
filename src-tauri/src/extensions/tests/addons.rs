//! What the official add-ons do with answers from servers and with the
//! player, which `addons.lua` plays the part of.

use super::*;

#[test]
fn the_official_add_ons_cope_with_what_servers_and_the_player_do() {
    let lua = Lua::new();
    let sources = lua.create_table().unwrap();
    for file in ["trakt-sync.lua", "watch-party.lua", "discord-rpc.lua", "torrent-downloader.lua"] {
        sources.set(file, catalog::bundled_source(file).unwrap()).unwrap();
    }
    lua.globals().set("sources", sources).unwrap();
    lua.load(include_str!("addons.lua")).set_name("addons.lua").exec().unwrap_or_else(|e| panic!("{e}"));
}
