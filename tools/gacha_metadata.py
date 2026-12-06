import copy
import hashlib
import json
import sys
from pathlib import Path

from bundles import Bundle, SerializedFile

def registration(bundle, name):
    matches = [entry for entry in bundle.entries()
               if entry.kind == 'MonoBehaviour' and entry.name == name]
    if len(matches) > 1:
        raise ValueError(f'more than 1 metadata object uses {name}')
    manifest_entry = next(entry for entry in bundle.entries() if entry.kind == 'AssetBundle')
    manifest = bundle.object(manifest_entry).parse_as_dict()
    links = [(key, value) for key, value in manifest['m_Container']
             if key.rsplit('/', 1)[-1] == name + '.asset']
    if not matches and not links:
        return None
    if len(matches) != 1 or len(links) != 1:
        raise ValueError(f'metadata registration for {name} is incomplete')
    entry = matches[0]
    pointer = links[0][1]['asset']
    if pointer != {'m_FileID': 0, 'm_PathID': entry.path_id}:
        raise ValueError(f'metadata container for {name} points to diff obj')
    start, count = links[0][1]['preloadIndex'], links[0][1]['preloadSize']
    preloads = manifest['m_PreloadTable'][start:start + count]
    if start < 0 or count < 1 or len(preloads) != count or pointer not in preloads:
        raise ValueError(f'metadata preload range for {name} is invalid')
    tree = bundle.object(entry).parse_as_dict()
    if not isinstance(tree.get('backName'), str) or not isinstance(tree.get('screenNames'), list):
        raise ValueError(f'{name} has unsupported schema')
    return entry, tree, manifest_entry, manifest, links[0]


def run(root):
    plan = json.loads((root / 'plan.json').read_text())
    results = []
    for platform, native in [('ios', 9), ('android', 13)]:
        directory = root / platform
        bundle = Bundle(directory / 'input.bundle')
        bundle.read_metadata(directory / 'input.json')
        if {int(member.target_platform) for member in bundle.bundle.files.values()
                if isinstance(member, SerializedFile)} != {native}:
            raise ValueError('wrong platform???')
        current = registration(bundle, plan['target'])
        donor = registration(bundle, plan['template']) if plan.get('template') else None
        changed = False
        if plan['mode'] == 'register' and current is None:
            if donor is None:
                raise ValueError("donor missing")
            source, tree, manifest_entry, manifest, (key, item) = donor
            archive = bundle.bundle.files[source.archive]
            before = {path: obj.get_raw_data() for path, obj in archive.objects.items()}
            tree = copy.deepcopy(tree)
            tree['m_Name'] = plan['target']
            salt = 0
            while True:
                path_id = int.from_bytes(hashlib.sha256(
                    f"gacha/meta_data/{plan['target']}/{salt}".encode()).digest()[:8], 'little', signed=True)
                if path_id and path_id not in archive.objects:
                    break
                salt += 1
            clone = copy.copy(bundle.object(source))
            clone.path_id = path_id
            clone.patch(tree)
            archive.objects[path_id] = clone
            pointer = copy.deepcopy(item)
            pointer['asset']['m_PathID'] = path_id
            start, count = item['preloadIndex'], item['preloadSize']
            preloads = copy.deepcopy(manifest['m_PreloadTable'][start:start + count])
            for preload in preloads:
                if preload == {'m_FileID': 0, 'm_PathID': source.path_id}:
                    preload['m_PathID'] = path_id
            pointer['preloadIndex'] = len(manifest['m_PreloadTable'])
            manifest['m_PreloadTable'].extend(preloads)
            manifest['m_Container'].append((key.rsplit('/', 1)[0] + '/' + plan['target'] + '.asset', pointer))
            manifest['m_Container'].sort(key=lambda entry: entry[0])
            bundle.object(manifest_entry).patch(manifest)
            output = directory / 'output.bundle'
            bundle.save(output, True)
            checked = Bundle(output)
            after = checked.bundle.files[source.archive].objects
            if len(after) != len(before) + 1 or any(after[path].get_raw_data() != raw
                    for path, raw in before.items() if path != manifest_entry.path_id):
                raise ValueError('existing object changed')
            current = registration(checked, plan['target'])
            if current is None or current[1] != tree:
                raise ValueError('failed verification')
            changed = True
        result = {'platform': platform, 'registered': current is not None,
                  'template_registered': donor is not None, 'changed': changed}
        if current:
            result['settings'] = {key: current[1][key] for key in ('backName', 'screenNames', 'movieBundleNames')}
        if changed:
            result['entry'] = json.loads((directory / 'output.json').read_text())
        results.append(result)
    (root / 'result.json').write_text(json.dumps({'platforms': results}))


if __name__ == '__main__':
    try:
        run(Path(sys.argv[1]))
    except Exception as error:
        print(str(error), file=sys.stderr)
        raise SystemExit(1)