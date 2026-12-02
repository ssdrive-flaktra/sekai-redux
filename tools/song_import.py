# python >= 3.14 needed
import io
import json
import shutil
import subprocess
import sys
import wave
from pathlib import Path

from PIL import Image, ImageOps
from UnityPy.files.SerializedFile import SerializedFile
from rg_converters.format import sus

from bundles import Bundle
from cri_audio import SoundBank

DIFFICULTIES = ('easy', 'normal', 'hard', 'expert', 'master', 'append')


def run(root):
    plan = json.loads((root / 'plan.json').read_text())
    music = plan['music_id']
    master_path = root / 'chart-master.sus'
    if not master_path.exists():
        master_path = root / 'chart.sus'
    if not master_path.exists():
        raise ValueError('atleast 1 chart needed')
    master_chart = master_path.read_bytes()
    charts, chart_info = {}, {}
    for name in DIFFICULTIES:
        path = root / f'chart-{name}.sus'
        provided = path.exists() or name == 'master'
        charts[name] = path.read_bytes() if path.exists() else master_chart
        score = sus.load(charts[name])
        if not 0 < score.combo_count <= 100000:
            raise ValueError(f'no notes')
        chart_info[name] = {'notes': score.combo_count, 'chart_end': score.duration,
            'uses_master': not provided, 'source': name if provided else 'master'}
    if not shutil.which('ffmpeg'):
        raise ValueError('no ffmpeg, please install it')
    wav_path = root / 'audio.wav'
    result = subprocess.run(['ffmpeg', '-nostdin', '-y', '-v', 'error', '-f', 'mp3',
        '-i', str(root / 'audio.mp3'), '-t', '1801', '-ar', '44100', '-ac', '2',
        '-c:a', 'pcm_s16le', str(wav_path)], capture_output=True, timeout=180)
    if result.returncode:
        raise ValueError('mp3 decode failed: ' + result.stderr.decode(errors='replace')[-600:])
    with wave.open(str(wav_path)) as audio:
        duration = audio.getnframes() / audio.getframerate()
    if not 0 < duration <= 1800:
        raise ValueError('invalid mp3 diration')
    lead_in = float(plan.get('lead_in_seconds', 9.0))
    if not 0 <= lead_in <= 30:
        raise ValueError('invalid leadin duration')
    tail = float(plan.get('tail_silence_seconds', 1.0))
    if not 0 <= tail <= 30:
        raise ValueError('invalid tail silence duration')
    gameplay = root / 'gameplay.wav'
    with wave.open(str(wav_path)) as source:
        with wave.open(str(gameplay), 'wb') as output:
            output.setparams(source.getparams())
            frames = round(lead_in * source.getframerate())
            output.writeframes(b'\0' * (frames * source.getnchannels() * source.getsampwidth()))
            while chunk := source.readframes(65536):
                output.writeframes(chunk)
            output.writeframes(b'\0' * (round(tail * source.getframerate()) * source.getnchannels() * source.getsampwidth()))
    preview = root / 'preview.wav'
    with wave.open(str(wav_path)) as source:
        with wave.open(str(preview), 'wb') as output:
            output.setparams(source.getparams())
            output.writeframes(source.readframes(min(source.getnframes(), 30 * source.getframerate())))
    audio_banks = {}
    for role in ('long', 'short'):
        template = Bundle(root / 'templates' / 'ios' / f'{role}.bundle')
        entry = next(e for e in template.entries() if e.kind == 'TextAsset' and e.name.endswith('.acb'))
        original = SoundBank(template.sound_bank(entry))
        if len(original.tracks) != 1 or original.tracks[0].cipher:
            raise ValueError('template does not have waveform???')
        bank = original.import_wav(0, gameplay if role == 'long' else preview, '')
        name = f'vs_{music:04}_01' + ('_short' if role == 'short' else '')
        bank = SoundBank(bank.rename(name))
        if bank.awb.alignment != 32 or bank.awb.offset_size != 4:
            raise ValueError('??????')
        audio_banks[role] = bank.data
    outputs = []
    targets = {'long': f'music/long/vs_{music:04}_01', 'short': f'music/short/vs_{music:04}_01',
        'jacket': f'music/jacket/jacket_s_{music}', 'score': f'music/music_score/{music:04}_01'}
    with Image.open(root / 'jacket.image') as jacket:
        jacket = ImageOps.exif_transpose(jacket).convert('RGBA')
    for platform, tag in [('ios', 'iOS'), ('android', 'Android')]:
        directory = root / 'output' / platform
        directory.mkdir(parents=True, exist_ok=True)
        for role, target in targets.items():
            source = root / 'templates' / platform / f'{role}.bundle'
            bundle = Bundle(source)
            bundle.read_metadata(source.with_suffix('.json'))
            manifest = next(e for e in bundle.entries() if e.kind == 'AssetBundle')
            bundle.rename(manifest, target)
            if role in audio_banks:
                entry = next(e for e in bundle.entries() if e.kind == 'TextAsset' and e.name.endswith('.acb'))
                bundle.replace_sound_bank(entry, audio_banks[role])
            elif role == 'score':
                found = set()
                for entry in bundle.entries():
                    if entry.kind == 'TextAsset':
                        found.add(entry.name)
                        if entry.name in charts:
                            bundle.replace_media(entry, charts[entry.name])
                if any(name not in found for name in DIFFICULTIES):
                    raise ValueError('no difficulty slots')
            else:
                entry = next(e for e in bundle.entries() if e.kind == 'Texture2D')
                asset = bundle.object(entry).parse_as_object()
                image = ImageOps.fit(jacket, (asset.m_Width, asset.m_Height), Image.Resampling.LANCZOS)
                pixels = io.BytesIO()
                image.save(pixels, 'PNG')
                bundle.replace_media(entry, pixels.getvalue())
            path = directory / (role + '.bundle')
            metadata = bundle.save(path, True)
            rebuilt = Bundle(path)
            entry = json.loads(metadata.read_text())
            if entry['fileSize'] != path.stat().st_size or entry['crc'] != rebuilt.bundle.content_crc:
                raise ValueError('verification fail')
            if role == 'score':
                if any(rebuilt.media(e)[0][1] != charts[e.name] for e in rebuilt.entries() if e.kind == 'TextAsset' and e.name in charts):
                    raise ValueError('chart changed mid conversion')
            if role in audio_banks:
                asset = next(e for e in rebuilt.entries() if e.kind == 'TextAsset' and e.name.endswith('.acb'))
                if rebuilt.sound_bank(asset) != audio_banks[role]:
                    raise ValueError('audio changed mid conversion')
            outputs.append({'platform': platform, 'role': role, 'entry': entry})
    artist = plan.get('artist', '').strip()
    if not artist:
        for line in master_chart.decode('utf-8-sig').splitlines():
            if line.startswith('#ARTIST '):
                artist = line[8:].strip().strip('"')[:160]
                break
    result = {'notes': chart_info['master']['notes'], 'charts': chart_info,
        'duration': duration, 'gameplay_duration': duration + lead_in + tail,
        'lead_in_seconds': lead_in, 'tail_silence_seconds': tail,
        'chart_end': max(info['chart_end'] for info in chart_info.values()),
        'artist': artist, 'outputs': outputs, 'warnings': []}
    for name, info in chart_info.items():
        if info['chart_end'] > duration + tail + 0.25:
            result['warnings'].append(f'chart ends after audio!!! game will lock up!!!')
    (root / 'result.json').write_text(json.dumps(result))


if __name__ == '__main__':
    try:
        run(Path(sys.argv[1]))
    except Exception as error:
        print(str(error), file=sys.stderr)
        raise SystemExit(1)
