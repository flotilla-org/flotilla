"""Turn the TRELLIS models into game meshes. Runs in Blender:
    blender -b -P forge.py -- MODEL_DIR OUT_DIR name...

A .mesh file is little-endian: b"MSH1", counts of vertices, indices and bones,
then 32-byte vertices, u32 indices, and bones as parent i32 + head xyz f32.
Space is Prism's: left-handed, Y up, facing +Z, the figure's right hand at +X.
"""
import bpy, bmesh, sys, os, struct, math
import numpy as np
from mathutils import Vector, Matrix

SRC, OUT, *NAMES = sys.argv[sys.argv.index("--") + 1:]
SRC, OUT = os.path.abspath(SRC), os.path.abspath(OUT)
os.makedirs(OUT, exist_ok=True)
C = bpy.context

# Joint positions as (x to the figure's left, height), in fractions of its height.
RIGS = {
    "saffron": dict(neck=.725, chest=.60, waist=.49, hip=(.050, .43), knee=(.082, .21), ankle=(.098, .055),
                    shoulder=(.105, .635), elbow=(.170, .545), wrist=(.212, .455), head=.735),
    "woad": dict(neck=.775, chest=.68, waist=.52, hip=(.052, .46), knee=(.082, .235), ankle=(.098, .06),
                 shoulder=(.115, .725), elbow=(.182, .60), wrist=(.200, .485), head=.80),
}


def clear():
    bpy.ops.wm.read_factory_settings(use_empty=True)


def load(name):
    bpy.ops.import_scene.gltf(filepath=f"{SRC}/glb_{name}.glb")
    ms = [o for o in C.scene.objects if o.type == "MESH"]
    bpy.ops.object.select_all(action="DESELECT")
    for o in ms:
        o.select_set(True)
    C.view_layer.objects.active = ms[0]
    if len(ms) > 1:
        bpy.ops.object.join()
    o = C.view_layer.objects.active
    bpy.ops.object.parent_clear(type="CLEAR_KEEP_TRANSFORM")
    bpy.ops.object.transform_apply(location=True, rotation=True, scale=True)
    for x in list(C.scene.objects):
        if x != o:
            bpy.data.objects.remove(x)
    return o


def coords(o):
    v = np.empty(len(o.data.vertices) * 3, np.float32)
    o.data.vertices.foreach_get("co", v)
    return v.reshape(-1, 3)


def put(o, v):
    o.data.vertices.foreach_set("co", v.astype(np.float32).ravel())
    o.data.update()


def ground(o, height=None):
    """Feet at zero, centred, optionally scaled to a height."""
    v = coords(o)
    lo, hi = v.min(0), v.max(0)
    v -= [(lo[0] + hi[0]) / 2, (lo[1] + hi[1]) / 2, lo[2]]
    if height:
        v *= height / (hi[2] - lo[2])
    put(o, v)


def copy(o, name):
    n = o.copy(); n.data = o.data.copy(); n.name = name
    C.scene.collection.objects.link(n)
    return n


def only(o):
    bpy.ops.object.select_all(action="DESELECT")
    o.select_set(True)
    C.view_layer.objects.active = o


def modify(o, kind, **k):
    only(o)
    m = o.modifiers.new("m", kind)
    for a, b in k.items():
        setattr(m, a, b)
    bpy.ops.object.modifier_apply(modifier=m.name)


def weld(o, dist=1e-5):
    bm = bmesh.new(); bm.from_mesh(o.data)
    bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=dist)
    bm.to_mesh(o.data); bm.free()


def closed(o, name, voxel):
    """A closed skin over a model made of many shells, keeping its largest piece."""
    n = copy(o, name); modify(n, "REMESH", mode="VOXEL", voxel_size=voxel)
    bm = bmesh.new(); bm.from_mesh(n.data); left = set(bm.verts); best = set()
    while left:
        seed = left.pop(); piece = {seed}; todo = [seed]
        while todo:
            for e in todo.pop().link_edges:
                for w in e.verts:
                    if w in left:
                        left.discard(w); piece.add(w); todo.append(w)
        if len(piece) > len(best): best = piece
    bmesh.ops.delete(bm, geom=[w for w in bm.verts if w not in best], context="VERTS")
    bm.to_mesh(n.data); bm.free()
    return n


def tris(o):
    o.data.calc_loop_triangles()
    return len(o.data.loop_triangles)


def reduce(o, target):
    modify(o, "TRIANGULATE")
    n = tris(o)
    if n > target:
        modify(o, "DECIMATE", ratio=target / n, use_collapse_triangulate=True)
    for p in o.data.polygons:
        p.use_smooth = True


def image_of(o):
    """Base colour texture as a float array, bottom row first."""
    for m in o.data.materials:
        for n in m.node_tree.nodes:
            if n.type == "BSDF_PRINCIPLED" and n.inputs["Base Color"].links:
                i = n.inputs["Base Color"].links[0].from_node
                while i.type != "TEX_IMAGE":
                    i = i.inputs[0].links[0].from_node
                return i.image
    raise SystemExit("no base colour")


def save_texture(img, name, size):
    if img.size[0] != size:
        img = img.copy(); img.scale(size, size)
    img.filepath_raw = f"{OUT}/{name}.png"; img.file_format = "PNG"; img.save()


def metal_into_alpha(o, name):
    """Save the metalness, to travel in the colour texture's alpha."""
    p = f"{OUT}/{name}.png"
    col = bpy.data.images.load(p); w, h = col.size
    for m in o.data.materials:
        for n in m.node_tree.nodes:
            if n.type == "BSDF_PRINCIPLED" and n.inputs["Metallic"].links:
                i = n.inputs["Metallic"].links[0].from_node
                while i.type != "TEX_IMAGE":
                    i = i.inputs[0].links[0].from_node
                img = i.image.copy(); img.scale(w, h)
                mr = np.array(img.pixels[:], np.float32).reshape(-1, 4)
                np.save(f"{OUT}/{name}_metal.npy", (mr[:, 2].reshape(h, w)[::-1] * 255).astype(np.uint8))
                print("METAL", name, float(mr[:, 2].mean()))
                return


def sample(img, uv):
    w, h = img.size
    px = np.array(img.pixels[:], np.float32).reshape(h, w, -1)
    x = np.clip((uv[:, 0] % 1) * w, 0, w - 1).astype(int)
    y = np.clip((uv[:, 1] % 1) * h, 0, h - 1).astype(int)
    return px[y, x, :3]


def write(o, name, colour=None, bones=None):
    me = o.data
    me.calc_loop_triangles()
    nt, nl = len(me.loop_triangles), len(me.loops)
    tri = np.empty(nt * 3, np.int32); me.loop_triangles.foreach_get("loops", tri)
    vi = np.empty(nl, np.int32); me.loops.foreach_get("vertex_index", vi)
    n = np.empty(nl * 3, np.float32); me.corner_normals.foreach_get("vector", n); n = n.reshape(-1, 3)
    uv = np.zeros(nl * 2, np.float32)
    if me.uv_layers.active:
        me.uv_layers.active.uv.foreach_get("vector", uv)
    uv = uv.reshape(-1, 2)
    p = coords(o)[vi]
    col = np.ones((nl, 4), np.float32)
    if colour is not None:
        col[:, :3] = colour[vi]
    joints = np.zeros((nl, 4), np.uint8); weights = np.zeros((nl, 4), np.uint8); weights[:, 0] = 255
    if bones:
        order = [b[0] for b in bones]
        remap = {g.index: order.index(g.name) for g in o.vertex_groups if g.name in order}
        J = np.zeros((len(me.vertices), 4), np.uint8); W = np.zeros((len(me.vertices), 4), np.float32); W[:, 0] = 1
        for v in me.vertices:
            gs = sorted(((g.weight, remap[g.group]) for g in v.groups if g.group in remap and g.weight > .01), reverse=True)[:4]
            t = sum(g[0] for g in gs)
            if t > 0:
                W[v.index] = 0
                for k, (w, j) in enumerate(gs):
                    J[v.index, k] = j; W[v.index, k] = w / t
        w8 = np.round(W * 255).astype(int); w8[:, 0] += 255 - w8.sum(1)
        joints, weights = J[vi], w8[vi].astype(np.uint8)
    game = lambda a: np.stack([-a[:, 0], a[:, 2], -a[:, 1]], 1)
    rec = np.zeros(nl, np.dtype([("p", "<f4", 3), ("n", "i1", 4), ("uv", "<u2", 2), ("c", "u1", 4), ("j", "u1", 4), ("w", "u1", 4)]))
    rec["p"] = game(p)
    rec["n"][:, :3] = np.round(np.clip(game(n), -1, 1) * 127)
    rec["uv"][:, 0] = np.round((uv[:, 0] % 1) * 65535); rec["uv"][:, 1] = np.round(((1 - uv[:, 1]) % 1) * 65535)
    rec["c"] = np.round(np.clip(col, 0, 1) * 255); rec["j"] = joints; rec["w"] = weights
    # Round positions so equal corners merge.
    rec["p"] = np.round(rec["p"], 5)
    u, inv = np.unique(rec, return_inverse=True)
    idx = inv.ravel()[tri].astype("<u4")
    with open(f"{OUT}/{name}.mesh", "wb") as f:
        bs = bones or []
        f.write(b"MSH1" + struct.pack("<3I", len(u), len(idx), len(bs)) + u.tobytes() + idx.tobytes())
        for _, parent, h in bs:
            f.write(struct.pack("<i3f", parent, -h[0], h[2], -h[1]))
    print(f"FORGED {name}: {len(u)} vertices, {len(idx) // 3} triangles, {len(bs)} bones")


def bake(high, low, name, size):
    """Fresh UVs on the low mesh, then colour and normals from the high one."""
    only(low)
    low.data.materials.clear()
    while low.data.uv_layers:
        low.data.uv_layers.remove(low.data.uv_layers[0])
    low.data.uv_layers.new(name="uv")
    bpy.ops.object.mode_set(mode="EDIT"); bpy.ops.mesh.select_all(action="SELECT")
    bpy.ops.uv.smart_project(angle_limit=math.radians(66), island_margin=.004)
    bpy.ops.object.mode_set(mode="OBJECT")
    mat = bpy.data.materials.new("bake"); mat.use_nodes = True; low.data.materials.append(mat)
    node = mat.node_tree.nodes.new("ShaderNodeTexImage"); mat.node_tree.nodes.active = node
    s = C.scene; s.render.engine = "CYCLES"; s.cycles.samples = 4
    s.render.bake.use_selected_to_active = True
    s.render.bake.cage_extrusion = .02; s.render.bake.max_ray_distance = .05; s.render.bake.margin = 8
    s.render.bake.use_pass_direct = s.render.bake.use_pass_indirect = False
    # Metal has no diffuse colour to bake.
    for m in high.data.materials:
        for n in m.node_tree.nodes:
            if n.type == "BSDF_PRINCIPLED":
                for l in list(n.inputs["Metallic"].links):
                    m.node_tree.links.remove(l)
                n.inputs["Metallic"].default_value = 0
    bpy.ops.object.select_all(action="DESELECT"); high.select_set(True); low.select_set(True); C.view_layer.objects.active = low
    for kind, tag in (("DIFFUSE", ""), ("NORMAL", "_n")):
        img = bpy.data.images.new(name + tag, size, size)
        if kind == "NORMAL":
            img.colorspace_settings.name = "Non-Color"
        node.image = img
        if kind == "NORMAL":  # in the model's own space, so the game needs no tangents
            bpy.ops.object.bake(type=kind, normal_space="OBJECT", normal_r="NEG_X", normal_g="POS_Z", normal_b="NEG_Y")
        else:
            bpy.ops.object.bake(type=kind, pass_filter={"COLOR"})
        save_texture(img, name + tag, size)


def pig():
    high = load("pig"); ground(high)
    v = coords(high); v /= v[:, 1].max() - v[:, 1].min(); put(high, v)  # one unit long
    img = image_of(high)
    low = closed(high, "low", .008); reduce(low, 3200)
    bake(high, low, "pig", 1024); write(low, "pig0")
    # Far pigs carry their colour in the vertices.
    me = high.data
    acc = np.zeros((len(me.vertices), 3)); cnt = np.zeros(len(me.vertices))
    vi = np.empty(len(me.loops), np.int32); me.loops.foreach_get("vertex_index", vi)
    uv = np.zeros(len(me.loops) * 2, np.float32); me.uv_layers.active.uv.foreach_get("vector", uv)
    np.add.at(acc, vi, sample(img, uv.reshape(-1, 2))); np.add.at(cnt, vi, 1)
    acc /= np.maximum(cnt, 1)[:, None]
    from mathutils.kdtree import KDTree
    hv = coords(high); kd = KDTree(len(hv))
    for i, p in enumerate(hv):
        kd.insert(p, i)
    kd.balance()
    for k, target in ((1, 760), (2, 240)):
        o = closed(high, f"p{k}", .012); reduce(o, target)
        c = np.array([np.mean([acc[i] for _, i, _ in kd.find_n(p, 24)], 0) for p in coords(o)])
        while o.data.uv_layers:
            o.data.uv_layers.remove(o.data.uv_layers[0])
        write(o, f"pig{k}", colour=c)


def prop(name, target, size, height=None):
    o = load(name); ground(o, height)
    img = image_of(o); weld(o); reduce(o, target)
    write(o, name); save_texture(img, name, size)


def baked(name, target, size, height=None):
    high = load(name); ground(high, height)
    low = closed(high, "low", .008); reduce(low, target)
    bake(high, low, name, size); write(low, name)


def spear():
    o = load("spear"); v = coords(o); v -= v.mean(0)
    axis = np.linalg.svd(v[::7], full_matrices=False)[2][0]
    t = v @ axis
    # The head is the pointed end: the thinner last twentieth.
    r = np.linalg.norm(v - np.outer(t, axis), axis=1); span = t.max() - t.min()
    if r[t > t.max() - .02 * span].mean() > r[t < t.min() + .02 * span].mean():
        axis = -axis
    q = Vector(axis).rotation_difference(Vector((0, -1, 0))).to_matrix()
    v = v @ np.array(q).T; v -= (v.max(0) + v.min(0)) / 2; v /= v[:, 1].max() - v[:, 1].min(); put(o, v)
    img = image_of(o); weld(o); reduce(o, 5000)
    write(o, "spear"); save_texture(img, "spear", 1024); metal_into_alpha(o, "spear")


def duellist(name):
    R = RIGS[name]
    o = load(name); ground(o, 1.); img = image_of(o); weld(o); reduce(o, 24000)
    v = coords(o)

    def centre(x, z, r=.05):
        near = v[(np.abs(v[:, 0] - x) < r) & (np.abs(v[:, 2] - z) < .03)]
        return float((near[:, 1].max() + near[:, 1].min()) / 2) if len(near) else 0.

    at = lambda x, z: (x, centre(x, z), z)
    bones = [("hips", -1, at(0, R["waist"] - .03)), ("chest", 0, at(0, R["chest"] - .04)), ("head", 1, at(0, R["neck"]))]
    for s, sign in (("R", -1), ("L", 1)):
        k = len(bones)
        bones += [(f"arm{s}", 1, at(sign * R["shoulder"][0], R["shoulder"][1])), (f"fore{s}", k, at(sign * R["elbow"][0], R["elbow"][1])),
                  (f"hand{s}", k + 1, at(sign * R["wrist"][0], R["wrist"][1]))]
        k = len(bones)
        bones += [(f"thigh{s}", 0, at(sign * R["hip"][0], R["hip"][1])), (f"shin{s}", k, at(sign * R["knee"][0], R["knee"][1])),
                  (f"foot{s}", k + 1, at(sign * R["ankle"][0], R["ankle"][1]))]
    arm = bpy.data.armatures.new("rig"); rig = bpy.data.objects.new("rig", arm); C.scene.collection.objects.link(rig)
    only(rig); bpy.ops.object.mode_set(mode="EDIT")
    tails = {}
    for i, (n, parent, h) in enumerate(bones):
        kids = [b for b in bones if b[1] == i]
        if n == "hips": t = bones[1][2]
        elif n == "chest": t = bones[2][2]
        elif n == "head": t = (0, h[1], .97)
        elif n.startswith("hand"): t = (h[0] * 1.06, h[1], h[2] - .075)
        elif n.startswith("foot"): t = (h[0] * 1.05, h[1] - .08, .015)
        else: t = kids[0][2]
        b = arm.edit_bones.new(n); b.head, b.tail = h, t
        if parent >= 0:
            b.parent = arm.edit_bones[bones[parent][0]]
    bpy.ops.object.mode_set(mode="OBJECT")
    # Heat weights need a closed skin. Weigh a voxel copy, then transfer.
    for voxel in (.009, .012, .016, .021):
        skin = closed(o, "skin", voxel); reduce(skin, 30000)
        bpy.ops.object.select_all(action="DESELECT"); skin.select_set(True); rig.select_set(True); C.view_layer.objects.active = rig
        bpy.ops.object.parent_set(type="ARMATURE_AUTO")
        lost = sum(1 for x in skin.data.vertices if not x.groups)
        print("WEIGHTS", name, voxel, "unweighted", lost, "of", len(skin.data.vertices))
        if lost * 20 < len(skin.data.vertices):
            break
        bpy.data.objects.remove(skin)
    for b in bones:
        o.vertex_groups.new(name=b[0])
    only(o)
    m = o.modifiers.new("w", "DATA_TRANSFER"); m.object = skin; m.use_vert_data = True
    m.data_types_verts = {"VGROUP_WEIGHTS"}; m.vert_mapping = "POLYINTERP_NEAREST"
    m.layers_vgroup_select_src = "ALL"; m.layers_vgroup_select_dst = "NAME"
    bpy.ops.object.modifier_apply(modifier="w")
    write(o, name, bones=bones); save_texture(img, name, 2048); metal_into_alpha(o, name)
    # A picture of the joints over the figure, to check by eye.
    for i, b in enumerate(bones):
        bpy.ops.mesh.primitive_uv_sphere_add(radius=.012, location=(b[2][0], -.5, b[2][2]))
        s = C.view_layer.objects.active; mt = bpy.data.materials.new("j"); mt.diffuse_color = (1, 0, .1, 1); s.data.materials.append(mt)
    bpy.data.objects.remove(skin)
    cam = bpy.data.objects.new("c", bpy.data.cameras.new("c")); cam.data.type = "ORTHO"; cam.data.ortho_scale = 1.05
    cam.location = (0, -3, .5); cam.rotation_euler = (math.pi / 2, 0, 0); C.scene.collection.objects.link(cam); C.scene.camera = cam
    s = C.scene; s.render.engine = "BLENDER_WORKBENCH"; s.display.shading.color_type = "MATERIAL"
    s.render.resolution_x = s.render.resolution_y = 700; s.render.filepath = f"{OUT}/check_{name}.png"; bpy.ops.render.render(write_still=True)


for n in NAMES:
    clear()
    if n == "pig": pig()
    elif n == "spear": spear()
    elif n in RIGS: duellist(n)
    elif n == "kerb": prop(n, 2600, 1024)
    elif n == "stone_b": baked(n, 2600, 1024, 1.)
    else: prop(n, 2600, 1024, 1.)
