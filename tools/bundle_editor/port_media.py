"""Transfer edited media into a bundle built for Android."""

from __future__ import annotations

import argparse
from collections import defaultdict
from pathlib import Path

from UnityPy.files.SerializedFile import SerializedFile

from bundles import Bundle


def platforms(bundle):
    return {
        member.target_platform.name
        for member in bundle.bundle.files.values()
        if isinstance(member, SerializedFile)
    }


def media_entries(bundle):
    entries = defaultdict(list)
    for entry in bundle.entries():
        if entry.kind in {"Texture2D", "TextAsset", "Font"} and entry.name:
            entries[entry.name].append(entry)
    return entries


def bundle_name(bundle):
    manifests = [entry for entry in bundle.entries() if entry.kind == "AssetBundle"]
    if len(manifests) != 1:
        raise ValueError("Choose a bundle with exactly one AssetBundle manifest.")
    tree = bundle.object(manifests[0]).parse_as_dict()
    return manifests[0], tree.get("m_AssetBundleName") or tree.get("m_Name")


def port(source_path, template_path, metadata_path, output, *, assets=None, target_name=None):
    paths = (source_path, template_path, metadata_path)
    metadata_output = output.with_suffix(".json")
    if any(out.resolve() == path.resolve() for out in (output, metadata_output) for path in paths):
        raise ValueError("out path needs to be different from in path")
    if not output.parent.is_dir():
        raise ValueError("folder needs to exist")

    source = Bundle(source_path)
    android = Bundle(template_path)
    if platforms(source) != {"iOS"} or platforms(android) != {"Android"}:
        raise ValueError(f"expected iOS source and Android template, got {platforms(source)} and {platforms(android)}.")
    android.read_metadata(metadata_path)
    _, source_name = bundle_name(source)
    manifest, current_name = bundle_name(android)
    target_name = target_name or source_name
    if not isinstance(target_name, str) or not target_name:
        raise ValueError("source has no bundle path, enter one")
    if target_name != current_name:
        authored_banks = {
            entry.name: source.media(entry)[0][1]
            for entry in source.entries()
            if entry.kind == "TextAsset" and entry.name.lower().endswith(".acb")
            and (assets is None or entry.name in assets)
        }
        android.rename(manifest, target_name, sound_bank_replacements=authored_banks)

    src, dst = media_entries(source), media_entries(android)
    names = sorted(set(assets or (src.keys() & dst.keys())))
    if not names:
        raise ValueError("no matching media objects")
    transferred = []
    for name in names:
        originals, targets = src.get(name, []), dst.get(name, [])
        if len(originals) != 1 or len(targets) != 1 or originals[0].kind != targets[0].kind:
            raise ValueError(f"{name!r} must identify one object of the same type in each bundle")
        original, target = originals[0], targets[0]
        if original.kind == "Texture2D":
            src_texture = source.object(original).parse_as_object()
            dst_texture = android.object(target).parse_as_object()
            if (src_texture.m_Width, src_texture.m_Height) != (dst_texture.m_Width, dst_texture.m_Height):
                raise ValueError(f"{name!r} has different dimensions")
        _, data = source.media(original)[0]
        android.replace_media(target, data)
        transferred.append(f"{original.kind} {name}")

    metadata = android.save(output, write_metadata=True)
    return transferred, sorted(src.keys() - set(names)), metadata


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="edited iOS bundle")
    parser.add_argument("template", type=Path, help="corresponding Android bundle")
    parser.add_argument("metadata", type=Path, help="JSON for the Android template")
    parser.add_argument("output", type=Path, help="new Android .bundle path")
    parser.add_argument("--asset", action="append", help="exact object name to transfer, repeat to select several")
    parser.add_argument("--bundle-name", help="target bundle path, defaults to the iOS source's path")
    args = parser.parse_args()
    try:
        transferred, omitted, metadata = port(
            args.source, args.template, args.metadata, args.output,
            assets=args.asset, target_name=args.bundle_name,
        )
    except (OSError, ValueError, RuntimeError) as error:
        parser.exit(1, f"{error}\n")
    for name in transferred:
        print(f"Ported {name}")
    print(f"Android upload pair: {args.output}, {metadata}")
    if omitted:
        print("Source media left out: " + ", ".join(omitted))


if __name__ == "__main__":
    main()