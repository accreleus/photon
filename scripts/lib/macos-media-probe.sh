#!/usr/bin/env bash
# Sourced, not executed: the media runtime probe shared by scripts/release/package-macos.sh
# (--verify) and scripts/build/photon-macos-app.sh.
#
# A Mach-O binary loading anything outside @executable_path/@loader_path/@rpath or the system
# is exactly the class of bug stage-gstreamer-macos.sh's staging-time checks exist to prevent
# (an absolute Homebrew path baked into a shipped binary); this re-runs the same shape of check
# against an already-produced bundle. Exits 1 on the first bundle that fails.
photon_media_runtime_probe() {
    local app="$1" bad=0 dir binary dep rpath
    local -a scan_dirs=()
    for dir in "$app/Contents/MacOS" "$app/Contents/Frameworks" "$app/Contents/PlugIns" "$app/Contents/Helpers"; do
        [[ -d "$dir" ]] && scan_dirs+=("$dir")
    done
    if [[ ${#scan_dirs[@]} -eq 0 ]]; then
        echo "    no MacOS/Frameworks/PlugIns/Helpers directory under $app -- nothing to probe"
        return 0
    fi
    while IFS= read -r binary; do
        file "$binary" 2>/dev/null | grep 'Mach-O' >/dev/null || continue
        while IFS= read -r dep; do
            case "$dep" in
                /System/*|/usr/lib/*|@*|"") continue ;;
                *)
                    echo "ERROR: ${binary#"$app"/} loads a non-bundle-relative path: $dep" >&2
                    bad=1 ;;
            esac
        done < <(otool -L "$binary" | tail -n +2 | awk '{print $1}')
        while IFS= read -r rpath; do
            case "$rpath" in
                /System/*|/usr/lib/*|@*|"") continue ;;
                *)
                    echo "ERROR: ${binary#"$app"/} retains an external LC_RPATH: $rpath" >&2
                    bad=1 ;;
            esac
        done < <(otool -l "$binary" | awk '/cmd LC_RPATH/{getline; getline; print $2}')
    done < <(find "${scan_dirs[@]}" -type f | sort)
    if [[ "$bad" -ne 0 ]]; then
        echo "ERROR: media runtime probe found an external load path in $app" >&2
        exit 1
    fi
    echo "    OK -- every MacOS/Frameworks/PlugIns/Helpers binary resolves only @-relative or system paths"
}
