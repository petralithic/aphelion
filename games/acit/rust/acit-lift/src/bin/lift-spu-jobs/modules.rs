//! Job modules that run whole in Rust.

use std::path::Path;

use acit_lift::{Result, spu};

/// The modules by where they are in the executable, with the SHA-256 of their bytes: the
/// particle job's placement modules (crates/engine, `jobs::particles::place`).
pub(super) const NATIVE_MODULES: &[(u32, &str)] = &[
    (
        0xBC_7B80,
        "b19cb8c676504b6ce9649451de1979237721e5d0b391f9652a8eb877447d3702",
    ),
    (
        0xBC_9480,
        "a9bb4eec6ebd22f37d6fa7bdada45709cdd302c536ae887a1a8ac5b24aa4d692",
    ),
    (
        0xBC_A600,
        "065c714ccdf942322ff8719f969254b706f29a98ec5cc2a30b8e42a58605bc3b",
    ),
    (
        0xBC_4580,
        "ab74db73e687ba1369fac140c1a3bb2dddd11bbe803e48923b6259fa69a9a90a",
    ),
    (
        0xBB_C980,
        "4cb3f2ac950486b67dd93e0f056ea5c3289916433b9750dad3ee0c4b61b90dad",
    ),
    (
        0xBB_DA80,
        "05a96d10f452b871dba7a9b4122213754b543e2d632168e6c35f566968ff94b2",
    ),
    (
        0xBB_EC80,
        "cbcbd5cf93a1a5d9d78f77a3ee6b1d64212f99dc1aaa82e3cffbf22aa687dcf4",
    ),
    (
        0xBC_0180,
        "64c12388ce3372474a450551cada5b13961f0428f7af318ee2e50568d97113ef",
    ),
    (
        0xBC_1700,
        "2099abe7c5e09cc847bc47d1ebf6f52e3060f1981b54ced9f9d2a0931fe5232a",
    ),
    (
        0xBC_3100,
        "778abb2b5cec26618bd912c06f1935eadd896e763ac6950d3f4f2e9ea1fbbbfc",
    ),
    (
        0xBB_B000,
        "040020d1bb363c37ed0444b8dadc1395d09f626e2c3b093fcdb4bd5ae3878812",
    ),
    (
        0xBB_A200,
        "3827a85fded12655ba835b6d99e29a4f3e478d9d6fa248d1305136bb1226f5ff",
    ),
    (
        0xBB_8180,
        "4b66e32a830061fcca6e10df9b54682b18f97df5798d3da9dd04029a68eb5666",
    ),
    (
        0xBB_8C80,
        "ca6502f77e07848517dd0e964d7dd64654bd463407a938a9d73bdb4eb0e23afd",
    ),
    (
        0xBB_9880,
        "9576d5776bf3cab380d7e4a051020bf44c491ae70028e8d3a047202da2b4ccd3",
    ),
    (
        0xBB_BF80,
        "83571c209e2be65406bd0731d645425c1bfc1f1ccc995fc95b6f76b0e01b75f2",
    ),
    (
        0xBB_7500,
        "ee64664b9656e0c2517a5be788e30ebb7bb29f726bb7bec57f6f3eb7b0e7bd36",
    ),
    (
        0xBB_7C80,
        "4419b24dac7a2283987e1089f932f6b4388e6359b7fc6ee0f93790e9f77b9e2a",
    ),
    (
        0xBC_CA80,
        "859414d5902e68d8f5752e67f14001f1284d04a627f22bd9e85937a84d8f1a7f",
    ),
    (
        0xBC_8C80,
        "20b23111301857724e64fe8cd951a01d529538ca292d50b70e84763837ebe3ae",
    ),
    (
        0xBC_B480,
        "904016cdd074bb2a9b102c6247bb345571b6d979d66e2eeb57fef4ef82846fb2",
    ),
    (
        0xBC_5480,
        "b2d81ba196ea8f402ae5141e05800cef752ee115140d4318a1cd1ff883f95304",
    ),
    (
        0xBC_5B00,
        "60b2498298a4cf507994affbc1870905c26e2b791448bd1fd75d136dfa895f63",
    ),
    (
        0xBC_6180,
        "21adee0e5484b531a5c5c6210d5b864680de42383d6305ac84093ddff283e83a",
    ),
    (
        0xBC_7300,
        "1b0c7911fc1b8dca2d6ca2e67b18e5aa896a08f7f188dbc461a0ad3ed6742da9",
    ),
    (
        0xBC_6780,
        "fff9411d8a642428c0755f442941b8bd3957e46fd76adbb3a1b28da4ddcac77a",
    ),
    (
        0xBC_6D80,
        "81e95299695e33dfa2e2e65c8ca6fe82ae99f04aaa6d98586a36cf67002ed0d5",
    ),
    (
        0xBC_8180,
        "8255c98654b1b5d25b86a9dd339733e31e3723287cc22e410b12328c8a15114d",
    ),
    (
        0xBC_8700,
        "f69c3cc4093421cc116e85f4feafa7b4e981f8a397f98f4a90a8f2e6dc9a273a",
    ),
    (
        0xBC_D680,
        "a61166c2313351bd86537708358a7a3c60690552262eea22e292d45fa860a9e0",
    ),
    (
        0xBC_DC00,
        "3cdc3dc4ad358b3f98adda298c134d1f53328fc98acb7b0ef103849fddc4f3fc",
    ),
    (
        0xBC_E180,
        "f2644cf3c569bd00a91c652b301c6963ad7e873c12786bba72e4ad1ecd62169d",
    ),
    (
        0xBC_E780,
        "aa175fe1249098ec4f9790eb6055f31bd21070550045eb143eb59bb8e3e69022",
    ),
    (
        0xBC_ED80,
        "4f1c6ec0e79571982846577ce7dc2e810c30b9a9522d3c28fc64a05fcf1eaf18",
    ),
    (
        0xBC_F400,
        "5091475366771a57401062a2d3a29d274cc31ae71a0e20cf7ffa56d5bf873cfe",
    ),
    (
        0xBC_F980,
        "3b38b14401edbd31f5279a0556d16ca0c8b4d22a8d1c6863edfc85775c7136f5",
    ),
    (
        0xBC_FF00,
        "a1fc323f11ba5a844cf62f4017f199ec9f55baeeb160aeb65fe616fa89569620",
    ),
    (
        0xBD_0480,
        "e9ffb093cf2140395e40ce908306d0dc58c76078b46cccef4a2a5a139b2a7b2d",
    ),
    (
        0xBD_0A00,
        "6a48e57faabe74b441bd1df929babde118021e2e71053d3c359b4aa71b282879",
    ),
    (
        0xBD_1080,
        "b744adc7073a073d171329ce10791bc4bd332d600e2400c526bfd872407c0a29",
    ),
    (
        0xBD_1300,
        "2c13799680fad8fcd1b146557d935b99e260eb8b06503ec814f07eda665e16f7",
    ),
    (
        0xBD_1600,
        "1f731818c366dabe6074f4aa86e20258d22c675ed35e5a23a4fa2abd0d2ba700",
    ),
    (
        0xBD_1900,
        "367d0055bfccee0386022bfecb601e3362b4f2d294ba78061c2158388bd2eb59",
    ),
    (
        0xBD_1C00,
        "4059347c67fc1862e8f2d445343ff86337bc75be3e6f4e96f30b0bc2731e36aa",
    ),
    (
        0xBD_2200,
        "fecdf02e4779ffb03ba5d0bfde26270989c7bd94a364e7ffdac6a13ae36bbbe7",
    ),
    (
        0xBD_2480,
        "b35161e0e0a79600d1de0f0f46324ddba2a043e2cb591c0fce3bba0dd1dedd4f",
    ),
    (
        0xBD_2700,
        "95034c0caee0d9dcd0efc7dd803ab0207903c412d1d23f64beb52172122c41e3",
    ),
    (
        0xBD_2980,
        "5f68dac69cce3d26514ff3b548af483cc6dd0ed4455af0cc6e9c8e3558e81382",
    ),
    (
        0xBD_2C80,
        "b8a9a1993cd7e3866fffa2163de694628cfa68313442fcc89555e74ada5c03f8",
    ),
    (
        0xBD_3200,
        "4fb0c707960a48373379b13b0439263869d867568cfeb7289e32fbf2f327d18f",
    ),
    (
        0xBD_3580,
        "f6e46b857bef779cd8738108af1f9e7af57c1f58e303dc047c1b7dca3bfb0a1e",
    ),
    (
        0xBD_3900,
        "3ad891e077b35b7a85c125f4b8e3bf363b0f5e9f68f55bcfa4f43e6df994395f",
    ),
    (
        0xBD_3D00,
        "2754f7e97a490edd9bf5c83f346c854bf9edd1cde696aa86587c1cc7716deeb0",
    ),
    (
        0xBD_4080,
        "8575e2964f1481acef4bbcadd6bb87f951a262d5eefe04aa52f42e1bfa557f48",
    ),
    (
        0xBD_4400,
        "a7a75cb5925d04f4ea3b17ccb11bbca2b7452a3e661bd620960aad1dbd17684e",
    ),
    (
        0xBD_4880,
        "a2b6e10abf0d9d80d36f07dd89540261a7608182d5957a24dd1f921807d16f93",
    ),
    (
        0xBD_4D00,
        "2100e3d7fc13d512d770ec5a02f22b3652e21654a060a7b9fc03e1734294d00d",
    ),
    (
        0xBD_5100,
        "5f5e2a4979b321fc3da08cce73bc99d1f03eae9a48559345bbdbaeff9ea6306c",
    ),
    (
        0xBD_5500,
        "404bf39d7a2b28d3f0853997dfbcd3ca5a79d22f0385a0dc458eaa07e8fad635",
    ),
    (
        0xBD_5880,
        "edf5136caf15037ebd86c0c645d40809e4237b81e33d8b58d0b654a91788d87d",
    ),
    (
        0xBD_5C00,
        "3e7068daa20f42a80ad80c44c7cfa6830400f3ac94513983bac0da4d4cb4d20b",
    ),
    (
        0xBD_5F80,
        "32f5973eecd7dab8696474964c9a566f62fe3cbde76f09f6c6048c10247712f7",
    ),
    (
        0xBD_6300,
        "beabc4c7cdb7184d78d92e94f42f87ba2ea6d9d605b673f2fcdb52997243cbd3",
    ),
    (
        0xBD_6680,
        "28b24d164f98cbccae2ffcb3d5be92d3a7c7d795412ec31f9df7d8cfcea9977a",
    ),
    (
        0xBD_6A80,
        "d606c0c6dc21c2b3d3a4b1cb3f8dd099b6b2dd826fed03b642dac9c3e12d0901",
    ),
    (
        0xBD_6F00,
        "cab5d817190163a4009d4f330f0e5247bdba3ed3a51856c54de6c918816964a5",
    ),
    (
        0xBD_7380,
        "0ea76b9577ae39490417cca3bf9c87cc265568d805ad69093fef56ffb78f3206",
    ),
    (
        0xBD_7780,
        "a0c7061a2a56370e6fdf3a989e3469cb0028dd4b2f4ce4a4bcd3da65d0f69190",
    ),
    (
        0xBD_7B00,
        "c8d823d8eb51e86a3db1f88ef46329f7483d5194cc93a8a259d0244590c27d28",
    ),
    (
        0xBD_7F80,
        "c53670b2f0842e878635f6c7e1a57c54e47c77027d4706374fe86295d34a1b3d",
    ),
    (
        0xBD_8400,
        "b0e9e6313af99c3f9bd6d4113b183e0ae84414c55f102717d021be5a8811de04",
    ),
    (
        0xBD_8980,
        "a48e1dbf99778cc7eba265fee44d460fdff2ee97441617362774ecb02ea4c669",
    ),
    (
        0xBD_8E80,
        "07851c706ff4247802974b0388a6b78adb4f6f0c54ad5516aef5a9749e73b60d",
    ),
    (
        0xBD_9480,
        "1c2548bb907edaf1b20782d95a814a4c3e57bfb56125fa1684900b8d401412c7",
    ),
    (
        0xBD_9800,
        "652ba3501f4f7cb734aad163bc768757ba2c1be6f36f1d40046452158ac2e9f7",
    ),
    (
        0xBD_9B00,
        "274c0475aada0426f28d622765078751440a389acfc5f95f2d0b17eaf0aaa692",
    ),
    (
        0xBD_9E00,
        "263925aec4910720caad407670ac46f81210e2ef16b970773239bfabe37cfaca",
    ),
    (
        0xBD_A400,
        "e48e127792212482da8a81b7c2a70031d609e91d76419ecf2cf1d0743d79c49d",
    ),
    (
        0xBD_A600,
        "bebef2be38d453c7134b51d9a4e0a3efc7b4ebfacbd1546d957d6b2e6727d6e2",
    ),
    (
        0xBD_A800,
        "fdec796266712dcdc89acea6d92f51955f60917d7d9abe49b170f3a0a5dea168",
    ),
    (
        0xBD_AA00,
        "57224babd12d69176f2d1ea05bef3b576810da2e99ae74cbd3669afeaca3c987",
    ),
    (
        0xBD_AC00,
        "c5cd99081c535baf684d6659e95c60ed9185f17702eede091235ee73c067dfed",
    ),
    (
        0xBD_AF00,
        "493d0c0d01ab2fd19ed2c318dd551466ccaee869794e5dccae4c0e0d99c6cb48",
    ),
    (
        0xBD_B180,
        "ee0eddbc27f5ff46909d433fd30d86555c811fb57b6fe7ff44ef55213c1d0e5a",
    ),
    (
        0xBD_B400,
        "35ec8e39a20ede429ad020c752233262c842978b6c569b879cffd8ac58ccfb24",
    ),
    (
        0xBD_B700,
        "cb5a9afc352444512aee726f150c91e878f8be4a6bd15b1829d335988f87c7e0",
    ),
    (
        0xBD_B980,
        "f35b529f35ae39c18f6edf9ebaba4aca706b5938b6ebaf53f6c879492be30604",
    ),
    (
        0xBD_BC00,
        "8a852bd351e76b52f2038926bdda4df475d4221c40bbb1bb2f1fb8e7397491d7",
    ),
    (
        0xBD_BE80,
        "f7b0c53bc1bf1c1707d37e36e21e64fbe8f14f6a09eb56252926f6cd68c04e31",
    ),
    (
        0xBD_C180,
        "ec0872c7cf7d88c25830c2ef955ad49857cde85f41662370b2efeba255a4ff98",
    ),
];

/// The module's place in the executable from its lift's name (`sub_BD1080_29C00`).
fn place(name: &str) -> Option<u32> {
    u32::from_str_radix(name.strip_prefix("sub_")?.split('_').next()?, 16).ok()
}

/// Have module `name` (bytes `raw`, lifted at `base`) ask its Rust version first, at the entry its
/// header names, if it is one of [`NATIVE_MODULES`].
pub(super) fn patch(path: &Path, name: &str, raw: &[u8], base: u64) -> Result<()> {
    let Some((module, sha)) = place(name)
        .and_then(|at| NATIVE_MODULES.iter().find(|m| m.0 == at))
        .copied()
    else {
        return Ok(());
    };
    let got = acit_lift::sha256_hex(raw);
    if got != sha {
        return Err(format!(
            "{name}: its bytes are {got}, not {sha}: check its Rust version first"
        ));
    }
    let entry = spu::module_entry(raw).ok_or_else(|| format!("{name}: no entry in its header"))?;
    let entry = base + u64::from(entry);
    let text = acit_lift::read(path)?;
    let eol = if text.contains(&b'\r') { "\r\n" } else { "\n" };
    let head = format!("void {name}_spu_func_{entry:08X}(spu_context* SPU_RESTRICT ctx) {{{eol}");
    if !acit_lift::contains(&text, head.as_bytes()) {
        return Err(format!(
            "{name}: no lifted function at its entry 0x{entry:X}"
        ));
    }
    let new = format!(
        "{head}    /* Aphelion: this module runs in Rust (crates/engine, jobs::particles). */{eol}    {{ extern int aph_particle_module_batch(void*, uint8_t*, uint32_t*, uint32_t); if (aph_particle_module_batch(ctx, SPU_LS_BASE(ctx), ctx->gpr[0]._u32, 0x{module:X}u)) {{ SPU_RET(ctx); }} }}{eol}"
    );
    acit_lift::write(
        path,
        &acit_lift::replace_first(&text, head.as_bytes(), new.as_bytes()),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_native_module_asks_its_rust_version_at_its_own_entry() {
        let at = super::place("sub_BD1080_29C00").unwrap();
        assert!(super::NATIVE_MODULES.iter().any(|m| m.0 == at));
        let dir = std::env::temp_dir().join(format!("aph-module-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("spu_recomp.c");
        let text =
            "void sub_X_spu_func_00029C20(spu_context* SPU_RESTRICT ctx) {\n        x = 1;\n}\n";
        std::fs::write(&path, text).unwrap();
        // Other bytes than the ones checked, and a module with no Rust version.
        assert!(super::patch(&path, "sub_BD1080_29C00", &[0; 64], 0x29C00).is_err());
        super::patch(&path, "sub_123456_29C00", &[0; 64], 0x29C00).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
