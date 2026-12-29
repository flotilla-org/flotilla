"""Render a finished simulation from burst.py as sprite frames.
    blender -b -P fire.py -- CACHE_DATA_DIR OUT_DIR
Flame goes in the colour and smoke density in the alpha."""
import bpy, sys, os, math, glob
src, out = map(os.path.abspath, sys.argv[sys.argv.index("--") + 1:][:2])
os.makedirs(out, exist_ok=True)
bpy.ops.wm.read_factory_settings(use_empty=True)
C = bpy.context; s = C.scene
mat = bpy.data.materials.new("gas"); mat.use_nodes = True; nt = mat.node_tree; nt.nodes.clear()
vol = nt.nodes.new("ShaderNodeVolumePrincipled"); o = nt.nodes.new("ShaderNodeOutputMaterial"); nt.links.new(vol.outputs[0], o.inputs["Volume"])
at = nt.nodes.new("ShaderNodeAttribute"); at.attribute_name = "flame"
mul = nt.nodes.new("ShaderNodeMath"); mul.operation = "MULTIPLY"; mul.inputs[1].default_value = 2.1
nt.links.new(at.outputs["Fac"], mul.inputs[0]); nt.links.new(mul.outputs[0], vol.inputs["Emission Strength"])
vol.inputs["Density"].default_value = 2.6; vol.inputs["Color"].default_value = (0, 0, 0, 1); vol.inputs["Emission Color"].default_value = (1, 1, 1, 1)
cam = bpy.data.objects.new("c", bpy.data.cameras.new("c")); cam.data.type = "ORTHO"; cam.data.ortho_scale = 4.2
cam.location = (0, -9, 2.); cam.rotation_euler = (math.pi / 2, 0, 0); s.collection.objects.link(cam); s.camera = cam
s.render.engine = "CYCLES"; p = C.preferences.addons["cycles"].preferences; p.compute_device_type = "OPTIX"; p.get_devices()
for x in p.devices: x.use = x.type == "OPTIX"
s.cycles.device = "GPU"; s.cycles.samples = 48; s.cycles.use_denoising = False
s.render.film_transparent = True; s.render.resolution_x = s.render.resolution_y = 256; s.view_settings.view_transform = "Raw"
s.render.image_settings.file_format = "PNG"; s.render.image_settings.color_mode = "RGBA"
for i, f in enumerate(sorted(glob.glob(src + "/*.vdb"))):
    v = bpy.data.volumes.new("v"); v.filepath = f; v.materials.append(mat)
    ob = bpy.data.objects.new("v", v); s.collection.objects.link(ob)
    ob.location = (-2, -2, -.2)  # the box starts at its corner
    if i == 0:
        v.grids.load(); C.view_layer.update(); print("GRIDS", [g.name for g in v.grids], [tuple(c) for c in ob.bound_box][::6], flush=True)
    s.render.filepath = os.path.join(out, f"f{i + 1:04d}.png"); bpy.ops.render.render(write_still=True)
    bpy.data.objects.remove(ob); bpy.data.volumes.remove(v)
