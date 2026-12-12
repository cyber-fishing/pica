#!/usr/bin/env python3
"""Validate a real Pica.app Info.plist through macOS plutil."""

import json
from pathlib import Path
import subprocess
import sys

MARKDOWN_UTI = "net.daringfireball.markdown"
MARKDOWN_EXTENSIONS = {"md", "markdown"}
IMAGE_UTIS = {
    "public.png", "public.jpeg", "com.compuserve.gif",
    "org.webmproject.webp", "com.microsoft.bmp",
}
USAGE_KEYS = (
    "NSDesktopFolderUsageDescription",
    "NSDocumentsFolderUsageDescription",
    "NSDownloadsFolderUsageDescription",
    "NSRemovableVolumesUsageDescription",
    "NSNetworkVolumesUsageDescription",
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def document_for(documents, uti):
    matches = [
        document
        for document in documents
        if uti in document.get("LSItemContentTypes", [])
    ]
    require(len(matches) == 1, f"expected one document declaration for {uti}")
    return matches[0]


def validate(info):
    """Check the document, UTI, default-handler and permission contracts."""
    require(isinstance(info, dict), "Info.plist root must be a dictionary")
    documents = info.get("CFBundleDocumentTypes")
    require(isinstance(documents, list), "CFBundleDocumentTypes is missing")
    require(
        len(documents) == 6,
        "declare Markdown, plain text, pictures, audio, movie and folder documents",
    )

    markdown = document_for(documents, MARKDOWN_UTI)
    require(markdown.get("CFBundleTypeRole") == "Editor", "Markdown role must be Editor")
    require(markdown.get("LSHandlerRank") == "Alternate", "Markdown rank must be Alternate")
    require(
        set(markdown.get("CFBundleTypeExtensions", [])) == MARKDOWN_EXTENSIONS,
        "Markdown extensions must be exactly md and markdown",
    )
    require(
        markdown.get("CFBundleTypeMIMETypes") == ["text/markdown"],
        "Markdown MIME type must be text/markdown",
    )

    plain = document_for(documents, "public.plain-text")
    require(plain.get("CFBundleTypeRole") == "Editor", "plain-text role must be Editor")
    require(
        set(plain.get("LSItemContentTypes", []))
        == {"public.plain-text", "public.utf8-plain-text"},
        "plain text must use the two narrow system UTIs, not public.text",
    )
    for uti in ("public.audio", "public.movie"):
        media = document_for(documents, uti)
        require(media.get("CFBundleTypeRole") == "Viewer", f"{uti} role must be Viewer")
        require(media.get("LSItemContentTypes") == [uti], f"{uti} must have its own declaration")
    image = document_for(documents, "public.png")
    require(image.get("CFBundleTypeRole") == "Viewer", "image role must be Viewer")
    require(
        set(image.get("LSItemContentTypes", [])) == IMAGE_UTIS,
        "image association must cover exactly the supported raster image UTIs",
    )
    for uti in IMAGE_UTIS:
        document_for(documents, uti)

    folder = document_for(documents, "public.folder")
    require(folder.get("CFBundleTypeRole") == "Editor", "folder role must be Editor")
    require(folder.get("LSHandlerRank") == "Alternate", "folder rank must be Alternate")
    require(
        folder.get("LSItemContentTypes") == ["public.folder"],
        "the folder declaration must not be combined with file types",
    )
    for document in documents:
        require(
            document.get("LSHandlerRank") == "Alternate",
            "every document association must remain an Alternate handler",
        )
        require(
            "public.text" not in document.get("LSItemContentTypes", []),
            "Pica must not offer to open every plain-text file",
        )
    for uti in ("public.plain-text", "public.audio", "public.movie", "public.png"):
        document = document_for(documents, uti)
        require(
            not document.get("CFBundleTypeExtensions")
            and not document.get("CFBundleTypeMIMETypes"),
            f"{uti} association must be content-UTI based, not an extension/MIME allowlist",
        )

    imported = info.get("UTImportedTypeDeclarations")
    require(isinstance(imported, list), "the imported Markdown UTI is missing")
    markdown_uti = [
        declaration
        for declaration in imported
        if declaration.get("UTTypeIdentifier") == MARKDOWN_UTI
    ]
    require(len(markdown_uti) == 1, "declare the Markdown UTI exactly once")
    declaration = markdown_uti[0]
    require(
        "public.text" in declaration.get("UTTypeConformsTo", []),
        "Markdown must conform to public.text without being registered as public.text",
    )
    tags = declaration.get("UTTypeTagSpecification", {})
    require(
        set(tags.get("public.filename-extension", [])) == MARKDOWN_EXTENSIONS,
        "the imported UTI must cover exactly the supported Markdown extensions",
    )
    require(tags.get("public.mime-type") == "text/markdown", "UTI MIME tag is wrong")
    require("CFBundleURLTypes" not in info, "local documents must not add a URL scheme")

    for key in USAGE_KEYS:
        require(
            isinstance(info.get(key), str) and info[key].strip(),
            f"{key} must explain workspace access",
        )

    ls_env = info.get("LSEnvironment")
    require(
        isinstance(ls_env, dict) and ls_env.get("MallocLargeCache") == "0",
        'LSEnvironment.MallocLargeCache must be "0" to prevent macOS libmalloc RSS retention',
    )


def read_with_plutil(path):
    """Lint and decode the bundle artifact, never a source-template string."""
    subprocess.run(["plutil", "-lint", str(path)], check=True)
    converted = subprocess.run(
        ["plutil", "-convert", "json", "-o", "-", str(path)],
        check=True,
        capture_output=True,
        text=True,
    )
    return json.loads(converted.stdout)


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: check_macos_info_plist.py Pica.app/Contents/Info.plist")
    path = Path(sys.argv[1])
    info = read_with_plutil(path)
    try:
        validate(info)
    except ValueError as error:
        raise SystemExit(f"{path}: {error}") from error
    print(f"{path}: document/media/folder associations and usage descriptions are valid")


if __name__ == "__main__":
    main()
