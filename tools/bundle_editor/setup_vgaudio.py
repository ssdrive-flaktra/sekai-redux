from pathlib import Path
import shutil
import subprocess
import tempfile


REPOSITORY = "https://github.com/Thealexbarney/VGAudio.git"
REVISION = "9d8f6ea04c83cccccb3dd7851a631bbd53a8dbbe"
PROJECT = """<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFramework>net10.0</TargetFramework>
    <OutputType>Exe</OutputType>
    <AssemblyName>VGAudioCli</AssemblyName>
    <EnableDefaultCompileItems>false</EnableDefaultCompileItems>
    <GenerateAssemblyInfo>false</GenerateAssemblyInfo>
  </PropertyGroup>
  <ItemGroup>
    <Compile Include="source/src/VGAudio/**/*.cs" />
    <Compile Include="source/src/VGAudio.Cli/**/*.cs" />
  </ItemGroup>
</Project>
"""


def main():
    git = shutil.which("git")
    dotnet = shutil.which("dotnet")
    if not git or not dotnet:
        raise SystemExit("install dotnet")
    output = Path(__file__).resolve().with_name(".vgaudio")
    with tempfile.TemporaryDirectory(prefix="redux-vgaudio-") as directory:
        workspace = Path(directory)
        source = workspace / "source"
        subprocess.run([git, "init", "--quiet", str(source)], check=True)
        subprocess.run([git, "fetch", "--depth=1", REPOSITORY, REVISION], cwd=source, check=True)
        subprocess.run([git, "checkout", "--quiet", "--detach", "FETCH_HEAD"], cwd=source, check=True)
        project = workspace / "VGAudioCli.csproj"
        project.write_text(PROJECT, encoding="utf-8")
        subprocess.run(
            [dotnet, "publish", str(project), "-c", "Release", "--no-self-contained",
             "-p:UseAppHost=false", "-o", str(output)],
            cwd=workspace, check=True,
        )
    print(f"VGAudio installed in {output}")


if __name__ == "__main__":
    main()
