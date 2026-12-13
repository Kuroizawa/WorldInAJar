#!/usr/bin/env python3
"""Lists the blocks whose block-state models have no elements: a block display of them draws
nothing (plan 18, appendix). Run it when the Minecraft version changes.

Unpack `assets/minecraft/blockstates` and `assets/minecraft/models` from the client jar of that
version into a scratch folder (not the repository) and pass the folder:

    python3 tools/preview-audit/find_undrawable_blocks.py <folder>

Remove from the output every block that the client's `BuiltInBlockModels.addDefaults` gives a
special model (chests, heads, banners, shulker boxes, pots, conduit, statues, end portal and
gateway in 26.4). What is left, apart from the air blocks, must be `barrier`, `structure_void`,
the plugin's `INVISIBLE_BLOCKS` (`src/interior/palette.rs`) and the fluids; a new block there
must be added to `INVISIBLE_BLOCKS` or drawn some other way.
"""
import json
import os
import sys

root = sys.argv[1]
bs = os.path.join(root, 'assets/minecraft/blockstates')
md = os.path.join(root, 'assets/minecraft/models')
cache = {}


def has_elements(name):
    name = name.split(':')[-1]
    if name not in cache:
        p = os.path.join(md, name + '.json')
        j = json.load(open(p)) if os.path.exists(p) else {}
        cache[name] = len(j['elements']) > 0 if 'elements' in j else ('parent' in j and has_elements(j['parent']))
    return cache[name]


def models(node, out):
    if isinstance(node, dict):
        if isinstance(node.get('model'), str):
            out.append(node['model'])
        for v in node.values():
            models(v, out)
    elif isinstance(node, list):
        for v in node:
            models(v, out)


for f in sorted(os.listdir(bs)):
    ms = []
    models(json.load(open(os.path.join(bs, f))), ms)
    if not any(has_elements(m) for m in set(ms)):
        print(f[:-5])
