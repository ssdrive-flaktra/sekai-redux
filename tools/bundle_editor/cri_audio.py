from __future__ import annotations

import re
import os
import shutil
import subprocess
import tempfile
from dataclasses import dataclass
from math import gcd
from pathlib import Path
from struct import pack, unpack_from


def rename_stem(value: str, original: str, replacement: str) -> str:
    prefix = original.casefold()
    match = value.casefold()
    if original and (match == prefix or match.startswith((prefix + ".", prefix + "_"))):
        return replacement + value[len(original):]
    return value


@dataclass(frozen=True)
class Track:
    index: int
    wave_id: int
    name: str
    rate: int = 0
    channels: int = 0
    samples: int = 0
    cipher: int = 0


class SoundBank:
    def __init__(self, data: bytes):
        try:
            from cricodecs import acb, awb, hca, utf, wav
        except ImportError as error:
            raise ValueError("Please make sure you installed the dependencies from requirements.txt") from error

        self.hca, self.utf, self.wav = hca, utf, wav
        self.data = data
        self.acb = None
        if data.startswith(b"@UTF"):
            self.acb = acb.load(data)
            self.name = self.acb.name
            self.awb = self.acb.load_awb()
            if self.awb is None:
                raise ValueError("Reference to an external bank")
        elif data.startswith(b"AFS2"):
            self.name = "AWB"
            self.awb = awb.load(data)
        else:
            raise ValueError("Not a criware asset")

        names = {}
        self.waveform_rows = {}
        if self.acb is not None:
            for row in range(self.acb.waveform_count):
                info = self.acb.waveform(row)
                if not info.streaming and info.memory_awb_id != 0xffff:
                    index = self.awb.find_index_by_wave_id(info.memory_awb_id)
                    if index is not None:
                        names.setdefault(index, info.name)
                        self.waveform_rows.setdefault(index, []).append(row)
        self.tracks = []
        for index in range(self.awb.file_count):
            wave_id = self.awb.wave_id(index)
            name = names.get(index) or f"Wave {wave_id}"
            raw = self.awb.file_bytes(index)
            if bytes(value & 0x7f for value in raw[:4]) == b"HCA\0":
                header = hca.load(raw).header()
                self.tracks.append(Track(
                    index, wave_id, name, header.fmt.sample_rate, header.fmt.channel_count,
                    header.sample_count(), header.cipher.type,
                ))
            else:
                self.tracks.append(Track(index, wave_id, name))

    def track_key(self, track: Track, value: str) -> int:
        value = value.strip()
        if not value and track.cipher != 56:
            return 0
        if not re.fullmatch(r"(?:0x)?[\da-fA-F]{1,16}", value, re.ASCII | re.IGNORECASE):
            raise ValueError("HCA key required")
        return int(value, 16)

    def export_wav(self, index: int, key: str) -> bytes:
        track = self.tracks[index]
        if not track.rate:
            raise ValueError("wav export needs HCA waveform")
        return self.hca.decode(self.awb.file_bytes(index), self.track_key(track, key), self.awb.subkey)

    def _read_wav(self, path: Path, track: Track):
        source = self.wav.load(path)
        if (source.sample_rate, source.channels) == (track.rate, track.channels):
            return source
        ffmpeg = shutil.which("ffmpeg")
        if not ffmpeg:
            raise ValueError(f"Please install ffmpeg or use a {track.rate}hz and {track.channels} channel wav")
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "converted.wav"
            result = subprocess.run(
                [ffmpeg, "-nostdin", "-loglevel", "error", "-i", str(path), "-ar", str(track.rate),
                 "-ac", str(track.channels), "-c:a", "pcm_s16le", str(output)],
                capture_output=True, timeout=120,
            )
            if result.returncode:
                raise ValueError(result.stderr.decode(errors="replace").strip() or "ffmpeg failed to convert the wav")
            return self.wav.load(output.read_bytes())

    @staticmethod
    def _set_values(table, column: str, changes: dict):
        fields = {field.name: field for field in table.columns}
        if column not in fields:
            return
        changes = {row: value for row, value in changes.items() if value != table.value(row, column)}
        if not changes:
            return
        if not fields[column].has_row:
            values = [table.value(row, column) for row in range(table.row_count)]
            table.set_column_flag(column, 0x50)
            changes = dict(enumerate(values)) | changes
        for row, value in changes.items():
            table.set(row, column, value)

    def _editable_acb(self):
        table = self.utf.load(self.data)
        table_end = unpack_from(">I", self.data, 0x04)[0] + 8
        data_start = unpack_from(">I", self.data, 0x10)[0] + 8
        offsets = [table_end, data_start]
        for column in table.columns:
            if column.type != self.utf.ColumnType.VLDATA:
                continue
            if column.has_default:
                ref = table.default_value_raw(column.name)
                if ref.size:
                    offsets.append(data_start + ref.offset)
            if column.has_row:
                for row in range(table.row_count):
                    ref = table.value_raw(row, column.name)
                    if ref.size:
                        offsets.append(data_start + ref.offset)

        divisor = gcd(*offsets)
        alignment = divisor & -divisor
        if alignment > 1:
            table.set_data_alignment(alignment)
        return table

    def _build_acb(self, table) -> bytes:
        result = table.build()
        if any(field.name == "Size" for field in table.columns) and table.value(0, "Size") == len(self.data):
            self._set_values(table, "Size", {0: len(result)})
            result = table.build()
        return result

    def rename(self, name: str) -> bytes:
        if self.acb is None:
            raise ValueError("asset does not support renaming")
        if name == self.name:
            return self.data

        top = self._editable_acb()
        self._set_values(top, "Name", {0: name})
        cue_data = top.data(0, "CueNameTable")
        changes = {}
        if cue_data:
            cues = self.utf.load(cue_data)
            changes = {i: rename_stem(cues.string(i, "CueName"), self.name, name) for i in range(cues.row_count)}
            self._set_values(cues, "CueName", changes)
            if len(cue_data) % 4 == 0:
                cues.set_data_alignment(4)
            self._set_values(top, "CueNameTable", {0: cues.build()})

        result = self._build_acb(top)
        rebuilt = SoundBank(result)
        if rebuilt.name != name or rebuilt.acb.embedded_awb_bytes() != self.acb.embedded_awb_bytes():
            raise ValueError("audio was not retained")
        if changes:
            cues = self.utf.load(self.utf.load(result).data(0, "CueNameTable"))
            if any(cues.string(row, "CueName") != value for row, value in changes.items()):
                raise ValueError("cue names were not retained")
        return result

    def _resize_cues(self, top, track: Track, samples: int, waveform_rows: list[int]):
        if not self.acb.cue_count:
            return
        cues = self.utf.load(top.data(0, "CueTable"))
        changes = {}
        old_ms = track.samples * 1000 // track.rate
        for row in range(self.acb.cue_count):
            resolution = self.acb.resolve_cue(row, max_paths=64)
            plans = [variant.plan.blocks for variant in resolution.plans]
            if not any(
                clip.waveform_index in waveform_rows
                for blocks in plans for block in blocks for clip in block.clips
            ):
                continue
            if (
                len(plans) != 1 or len(plans[0]) != 1 or len(plans[0][0].clips) != 1
                or plans[0][0].clips[0].start_time_us != 0 or plans[0][0].block_index is not None
                or plans[0][0].authored_loop_count or cues.value(row, "Length") != old_ms
            ):
                raise ValueError("?????")
            changes[row] = samples * 1000 // track.rate
        if changes:
            self._set_values(cues, "Length", changes)
            self._set_values(top, "CueTable", {0: cues.build()})

    @staticmethod
    def _loop_samples(header):
        if not header.loop.enabled:
            return None
        delay = header.fmt.encoder_delay
        loop = header.loop
        return (
            loop.start_frame * 1024 + loop.start_delay - delay,
            (loop.end_frame + 1) * 1024 - loop.end_padding - delay,
        )

    @staticmethod
    def _restore_loop(audio: bytes, header, loop: tuple[int, int]) -> bytes:
        header_end = header.file.header_size
        chunk_start = 0x28
        if (
            header.file.version != 0x200
            or audio[0x18:0x1c] != b"comp"
            or audio[chunk_start:chunk_start + 10] != b"ciph\0\0pad\0"
            or header_end < chunk_start + 28
            or any(audio[chunk_start + 10:header_end - 2])
        ):
            raise ValueError("cannot hold loop points")
        start, end = (sample + header.fmt.encoder_delay for sample in loop)
        start_frame, start_skip = divmod(start, 1024)
        end_frame = (end - 1) // 1024
        end_skip = (end_frame + 1) * 1024 - end
        chunk = pack(">4sIIHH", b"loop", start_frame, end_frame, start_skip, end_skip)
        updated = audio[:chunk_start] + chunk + audio[chunk_start:header_end - 2 - len(chunk)]
        crc = 0
        for byte in updated:
            crc ^= byte << 8
            for _ in range(8):
                crc = ((crc << 1) ^ (0x8005 if crc & 0x8000 else 0)) & 0xffff
        return updated + pack(">H", crc) + audio[header_end:]

    def _encode_wav(self, source, header, loops: tuple[int, int] | None) -> bytes:
        local = Path(os.environ.get("SEKAI_REDUX_VGAUDIO_DLL", Path(__file__).resolve().parent / ".vgaudio" / "VGAudioCli.dll"))
        dotnet = shutil.which("dotnet")
        executable = shutil.which("VGAudioCli")
        if dotnet and local.is_file():
            command = [dotnet, str(local)]
        elif executable:
            command = [executable]
        else:
            raise ValueError("VGAudio not found")

        bitrate = (header.codec.frame_size * 8 * source.sample_rate + 1023) // 1024
        with tempfile.TemporaryDirectory(prefix="redux-hca-") as directory:
            input_path = Path(directory) / "input.wav"
            output_path = Path(directory) / "output.hca"
            input_path.write_bytes(self.wav.build_bytes(source.pcm16le(), source.sample_rate, source.channels))
            process = subprocess.run(
                [*command, "-i", str(input_path), "-o", str(output_path), "--bitrate", str(bitrate), "--no-loop"],
                capture_output=True, timeout=120,
            )
            if process.returncode or not output_path.is_file():
                detail = (process.stderr or process.stdout).decode(errors="replace").strip()
                raise ValueError(f"could not encode wav: {detail[-500:]}")
            audio = output_path.read_bytes()
        if loops:
            audio = self._restore_loop(audio, self.hca.load(audio).header(), loops)
        return audio

    def import_wav(self, index: int, path: Path, key: str) -> SoundBank:
        track = self.tracks[index]
        if not track.rate:
            raise ValueError("hca waveform not found")
        keycode = self.track_key(track, key)
        original = self.awb.file_bytes(index)
        header = self.hca.load(original).header()
        source = self._read_wav(path, track)
        if not source.sample_count:
            raise ValueError("no audio???????")
        waveform_rows = self.waveform_rows.get(index, [])
        if source.sample_count != track.samples and (
            self.acb is None or not waveform_rows or header.loop.enabled
        ):
            raise ValueError(f"length of {track.samples:,} samples required")

        loops = self._loop_samples(header)
        audio = self._encode_wav(source, header, loops)
        if track.cipher:
            audio = self.hca.encrypt(audio, track.cipher, keycode, self.awb.subkey)
        encoded = self.hca.load(audio).header()
        if encoded.sample_count() != source.sample_count or encoded.cipher.type != track.cipher:
            raise ValueError("could not retain sample/enc")
        if (
            encoded.fmt.sample_rate != track.rate
            or encoded.fmt.channel_count != track.channels
            or encoded.codec.frame_size != header.codec.frame_size
        ):
            raise ValueError("debug1")
        if self._loop_samples(encoded) != loops:
            raise ValueError("debug2")

        rebuilt_awb = type(self.awb).load(self.awb.save_bytes())
        rebuilt_awb.replace_bytes(index, audio)
        result = rebuilt_awb.save_bytes()
        offset_bits = self.awb.offset_size * 8
        if len(result) >= 1 << offset_bits:
            raise ValueError(f"replacement does not fit {offset_bits}bit offsets.")
        if self.acb is not None:
            top = self._editable_acb()
            if source.sample_count != track.samples:
                waveforms = self.utf.load(top.data(0, "WaveformTable"))
                self._set_values(waveforms, "NumSamples", dict.fromkeys(waveform_rows, source.sample_count))
                self._set_values(top, "WaveformTable", {0: waveforms.build()})
                self._resize_cues(top, track, source.sample_count, waveform_rows)
            self._set_values(top, "AwbFile", {0: result})
            result = self._build_acb(top)
        rebuilt = SoundBank(result)
        if (
            rebuilt.awb.alignment != self.awb.alignment
            or rebuilt.awb.id_size != self.awb.id_size
            or rebuilt.awb.offset_size != self.awb.offset_size
        ):
            raise ValueError("replacement does not fit")
        if (
            [track.wave_id for track in rebuilt.tracks] != [track.wave_id for track in self.tracks]
            or rebuilt.awb.file_bytes(index) != audio
        ):
            raise ValueError("replacement did not retain bs")
        return rebuilt
