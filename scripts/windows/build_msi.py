"""Generate WiX 3 input for a per-user, upgradable x64 Windows Installer package."""

import hashlib
import re
import sys
import uuid
import xml.etree.ElementTree as ET
from pathlib import Path

WIX = "http://schemas.microsoft.com/wix/2006/wi"
# This identity must remain stable across releases.
UPGRADE_CODE = uuid.UUID("2aae3263-db75-4822-bc13-689365a28b82")
REGISTRY = r"Software\Cyber Fishing\Pica\Installer"


def identity(name):
    return hashlib.sha256(name.casefold().encode("utf-8")).hexdigest()[:24]


def guid(name):
    return str(uuid.uuid5(UPGRADE_CODE, name.casefold())).upper()


def generate(root, version, output):
    if not re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", version):
        raise ValueError("expected a stable three-part version")
    if any(n > limit for n, limit in zip(map(int, version.split(".")), (255, 255, 65535))):
        raise ValueError("version cannot be represented by Windows Installer")
    for required in ("pica.exe", "pica-desktop.exe", "pica.ico", "LICENSE", "export-runtime/runtime.toml"):
        if not (root / required).is_file():
            raise ValueError(f"missing installer input {required}")

    child = ET.SubElement
    wix = ET.Element("Wix", xmlns=WIX)
    product = child(wix, "Product", Id="*", Name="Pica", Manufacturer="Cyber Fishing",
                    Language="1033", Version=version, UpgradeCode=str(UPGRADE_CODE).upper())
    child(product, "Package", InstallerVersion="500", Compressed="yes", InstallScope="perUser")
    child(product, "MajorUpgrade", Schedule="afterInstallInitialize",
          DowngradeErrorMessage="A newer version of Pica is already installed.")
    child(product, "MediaTemplate", EmbedCab="yes", CompressionLevel="high")
    child(product, "Icon", Id="Pica.ico", SourceFile=str(root / "pica.ico"))
    child(product, "Property", Id="ARPPRODUCTICON", Value="Pica.ico")
    child(product, "Property", Id="ARPURLINFOABOUT", Value="https://github.com/cyber-fishing/pica")
    child(product, "UIRef", Id="WixUI_Minimal")
    license_text = (root / "LICENSE").read_text(encoding="utf-8")
    escaped = (license_text.replace("\\", r"\\").replace("{", r"\{")
               .replace("}", r"\}").replace("\n", "\\par\n"))
    rtf = output.with_suffix(".rtf")
    rtf.write_text(r"{\rtf1\ansi\fs18 " + escaped + "}", encoding="ascii")
    child(product, "WixVariable", Id="WixUILicenseRtf", Value=str(rtf))

    top = child(product, "Directory", Id="TARGETDIR", Name="SourceDir")
    child(top, "Directory", Id="ProgramMenuFolder")
    local = child(top, "Directory", Id="LocalAppDataFolder")
    programs = child(local, "Directory", Id="UserPrograms", Name="Programs")
    directory = child(programs, "Directory", Id="INSTALLFOLDER", Name="Pica")
    feature = child(product, "Feature", Id="Pica", Title="Pica", Level="1")
    directories = {root: directory}
    cleaned = set()

    # A unique HKCU key path per component works for user profiles. Stable
    # component IDs allow upgrades without owning anything outside this install.
    def component(parent, key):
        cid = "c" + identity(key)
        elem = child(parent, "Component", Id=cid, Guid=guid(key), Win64="yes")
        child(elem, "RegistryValue", Root="HKCU", Key=REGISTRY, Name=cid,
              Type="integer", Value="1", KeyPath="yes")
        child(feature, "ComponentRef", Id=cid)
        return elem

    marker = output.with_name("pica-installed")
    marker.write_text("msi\n", encoding="ascii")
    for path in [*sorted(root.rglob("*")), marker]:
        if path.is_symlink():
            raise ValueError(f"installer input must not be a link: {path.name}")
        if path == marker:
            rel = path.name
            parent = directory
        else:
            rel = path.relative_to(root).as_posix()
            parent = directories[path.parent]
        if rel in {"Install-Pica.ps1", "Uninstall-Pica.ps1"}:
            continue
        if path.is_dir():
            directories[path] = child(parent, "Directory", Id="d" + identity(rel), Name=path.name)
            continue
        if not path.is_file():
            raise ValueError(f"unexpected installer input: {rel}")
        elem = component(parent, rel)
        file_id = "DesktopExe" if rel == "pica-desktop.exe" else "f" + identity(rel)
        child(elem, "File", Id=file_id, Source=str(path), Name=path.name)
        ancestor = parent.attrib["Id"]
        if ancestor not in cleaned:
            child(elem, "RemoveFolder", Id="rm" + ancestor, On="uninstall")
            cleaned.add(ancestor)

    shell = component(directory, "shell-integration")
    child(shell, "Shortcut", Id="StartMenuPica", Directory="ProgramMenuFolder",
          Name="Pica", Target="[#DesktopExe]", WorkingDirectory="INSTALLFOLDER", Icon="Pica.ico")
    child(shell, "RemoveFolder", Id="rmUserPrograms", Directory="UserPrograms", On="uninstall")
    for path, elem in directories.items():
        name = elem.attrib["Id"]
        if name not in cleaned:
            child(shell, "RemoveFolder", Id="rm" + name, Directory=name, On="uninstall")
    # Add an Open With choice. Never replace the user's default application.
    classes = r"Software\Classes"
    prog = classes + r"\Pica.Installed.Markdown"
    child(shell, "RegistryValue", Root="HKCU", Key=prog, Type="string", Value="Pica Markdown document")
    child(shell, "RegistryValue", Root="HKCU", Key=prog + r"\shell\open\command",
          Type="string", Value='"[#DesktopExe]" "%1"')
    child(shell, "RegistryValue", Root="HKCU", Key=classes + r"\.md\OpenWithProgids",
          Name="Pica.Installed.Markdown", Type="string", Value="")
    ET.indent(wix)
    ET.ElementTree(wix).write(output, encoding="utf-8", xml_declaration=True)


if __name__ == "__main__":
    generate(Path(sys.argv[1]).resolve(), sys.argv[2], Path(sys.argv[3]).resolve())
