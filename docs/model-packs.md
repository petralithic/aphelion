# Model packs: your own model in place of the game's

A model pack puts a model you made in place of one of the game's: its own triangles, UVs and textures, moved by the game's bones. It is made from a glTF file (Blender and most other tools export one) with `model-pack`, and it can be shared as a download of its own, apart from Aphelion.

You need Aphelion with your own copy of the game, since a pack is fitted to meshes and textures dumped from it. Nothing you share has to contain them.

## 1. Find the surface

The game draws a model as a few *surfaces*, each with one set of textures. Play a moment with the model on screen and two dumps on:

```sh
APH_MESH_DUMP_DIR=~/dump/mesh APH_TEXTURE_DUMP_DIR=~/dump/textures   # in the game's environment
hero-mesh info ~/dump/mesh > meshes.txt                              # key, program, surface, size
```

A surface's key is 16 hex digits. Known weapons are listed in `games/acit/mesh-weapons`. Then write the game's mesh of it out to model over:

```sh
model-pack template ~/dump/mesh 0123456789abcdef template.glb
```

The template has the surface's size, place and UVs, and its bones as joints named `bone_3`, the number being the game's. It is the game's own mesh: use it as a guide and never share it.

A surface also has three textures: colour, a normal map (blue in the dump) and a gloss mask (mostly red: red is shine, blue is glow). Find them in the texture dump by their picture. The game streams a texture in at a small size first, and each size has a key of its own, so look for a half-size copy of each and list both. A size you leave out shows the game's texture on your UVs for a moment while a level loads, or whenever that size is in use.

## 2. Model and export

- **Size and place:** model over the template and keep its scale and origin. The numbers are large (a wrench is thousands of units long). Apply all transforms before exporting.
- **One object, one material:** join everything into one mesh and bake its materials into one. The game draws a surface with one set of textures.
- **Bones:** with no skin, each point takes the weights of the nearest place on the game's mesh, which is right for most weapons and armour. To set them yourself, use the template's armature and vertex groups, at most four bones a vertex, all weights normalised. A pack uses no more bones a vertex than the game's own mesh does. A surface the game moves as one piece takes no skin.
- **Material:** Principled BSDF as glTF knows it: base colour, metallic, roughness, normal map, emission. Textures up to 4096, in steps of 4. The base colour's alpha isn't used.
- **Limits:** 65,536 vertices a surface, counting each UV seam and hard edge twice. A few tens of thousands of triangles is plenty for something held in the hand.
- **Blender:** File > Export > glTF 2.0, format glTF Binary (.glb), +Y Up, Normals and UVs on, Images as PNG (Automatic keeps PNG).

## 3. Describe and build

Put the `.glb` files in a folder with a `model-pack.json`:

```json
{
  "format": 1,
  "name": "Brass wrench",
  "author": "Your name",
  "licence": "CC-BY-4.0",
  "models": [
    {
      "file": "wrench-head.glb",
      "surface": "0123456789abcdef",
      "textures": {
        "colour": ["0123456789abcdef-512x512-86", "1123456789abcdef-256x256-86"],
        "normal": ["2123456789abcdef-512x512-88", "3123456789abcdef-256x256-88"],
        "gloss": ["4123456789abcdef-512x512-86", "5123456789abcdef-256x256-86"]
      }
    }
  ]
}
```

`name`, `author` and `licence` are required. If the model keeps the game's UVs and textures, leave `textures` out and add `"game_uvs": true`.

```sh
model-pack build my-pack ~/dump/mesh out
```

Everything is checked first, and nothing is written until it all passes. The messages say what to change:

| Message | What it means |
| --- | --- |
| `scale: it is 0.010 times the size` | Exported in metres, or with a transform not applied |
| `place: its middle is ... away` | Its origin moved |
| `rig: bones 9 aren't this surface's (it has 4, 7)` | It is weighted to another armature |
| `surface ... isn't in this mesh dump` | A wrong key, or the model wasn't on screen while dumping |
| `name the surface's colour, normal and gloss textures` | With new UVs the game's own textures would be laid over them wrongly |

The result is `out/mesh-pack` (the model in every form the game draws the surface with, so its shadow and depth match), `out/texture-pack` (your textures and material maps) and `out/model-pack.json` (name, author, licence, surfaces). `out/levels` holds two coarser versions, about a half and a fifth of the triangles. **The game doesn't use those yet:** the full model is drawn at every distance.

**Shared textures:** several surfaces can wear one texture, and a texture is replaced wherever it is used. If your model changes the texture of a wrench's head and the grip uses it too, the grip gets your picture on its old UVs. Make models for all of them, on one shared texture. Textures are named once in a pack: in one model's entry, with `"game_uvs": true` and no `textures` in the others'.

## 4. See it

Start the game with the folders, in the Remastered look (Classic never shows packs):

```sh
APH_MESH_PACK=out/mesh-pack APH_TEXTURE_PACK=out/texture-pack
```

They take the place of the profile's own packs for that run. To keep the pack, join it with yours: `mesh-pack merge NEW OLD out/mesh-pack` for the models, and copy the texture pack's files (adding the rows of its `materials.tsv` to yours). `mesh-pack check` and `texture-pack check` read a pack as the game does.

## 5. Share it

Share the `out` folder as a zip on any site you like. Aphelion's own repository, issues and releases don't take packs. The `author` and `licence` you gave are in `model-pack.json` and in every model file.

- **Only your own work.** Never share the dumps, the template, or a model made by editing the game's mesh. `model-pack` marks a pack `"contains_game_meshes": true` when a model came from the template file or more than a twentieth of its points are the game's: keep such a pack to yourself. The mark is a help, not a judge.
- Textures painted over the game's, and other people's models, need their owners' permission like anything else.
- Pick a licence people know: CC0-1.0, CC-BY-4.0 or CC-BY-NC-4.0.
- Say which game version it was made on. Keys come from the game's data, so a pack may not fit a version whose data differs.
