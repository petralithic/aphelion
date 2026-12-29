# Light packs

A light pack replaces the lightmaps a level came with by ones traced ray by ray: the sun, the sky, the light that bounces between surfaces, and what glows. They are made from your own game files on your own computer, and this repository holds none.

The game loads one with the Remastered look and two switches. Traced light is off by default:

```sh
APH_LIGHT_PACK=FOLDER APH_REMASTER_TRACED_LIGHT=1 APH_REMASTER_PLACED_LIGHTS=0
```

Placed lights are off because the traced maps already hold that light.

## Making one

```sh
cargo run --release -p aphelion-light-bake --bin light-bake -- USRDIR LEVEL - OUT 12 0 --looks all
```

`USRDIR` is the game's `PS3_GAME/USRDIR` and `LEVEL` a folder of `packed/levels`, such as `zolar_forest`. A whole level takes about half an hour on five cores of an M1 Pro. With 0 in place of 12 it bakes nothing and says how bright the level would be, which takes a minute or two.

Put `OUT/bold` in the light pack as `maps/LEVEL`. The pack holds one folder a level, and the game loads them all. A map that two levels share stays the game's own, because each level lights it differently.

## What it does to a level

- The sun's direction and colour come from the level's own maps, so the light still agrees with the sky.
- A level keeps about its old brightness, and pale surfaces about their old highlights.
- Every surface keeps a share of the artists' light, because lamps aren't traced. Leaves keep the most.
- Props and plants whose light is stored in their vertices stay as they were.

It is meant for levels lit by a sun. Levels lit by lamps gain little: `--touch` keeps their light and only traces what stands near each surface.

