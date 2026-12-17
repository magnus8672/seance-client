param([switch]$DependenciesOnly)
$ErrorActionPreference = 'Stop'
$client = Split-Path -Parent $PSScriptRoot
$source = Join-Path $client 'native/rdp'
$build = Join-Path $client 'src-tauri/target/rdp-native'
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
$vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { throw 'Visual Studio C++ Build Tools are required.' }
$cmake = Join-Path $vs 'Common7/IDE/CommonExtensions/Microsoft/CMake/CMake/bin/cmake.exe'
$vcpkgRoot = Join-Path $vs 'VC/vcpkg'
$vcpkg = Join-Path $vcpkgRoot 'vcpkg.exe'
& $vcpkg install --triplet x64-windows-static-md "--x-manifest-root=$source" "--x-install-root=$build/vcpkg_installed"
if ($LASTEXITCODE -ne 0) { throw 'RDP dependency restore failed.' }
if ($DependenciesOnly) { return }
& $cmake -S $source -B $build -G 'Visual Studio 18 2026' -A x64 "-DCMAKE_TOOLCHAIN_FILE=$vcpkgRoot/scripts/buildsystems/vcpkg.cmake" '-DVCPKG_TARGET_TRIPLET=x64-windows-static-md'
if ($LASTEXITCODE -ne 0) { throw 'Native RDP configure failed.' }
& $cmake --build $build --config Release --target seance-rdp seance-rdp-tests seance-rdp-audio-tests seance-rdp-smartcard-tests --parallel 8
if ($LASTEXITCODE -ne 0) { throw 'Native RDP build failed.' }
& (Join-Path (Split-Path $cmake) 'ctest.exe') --test-dir $build -C Release --output-on-failure
if ($LASTEXITCODE -ne 0) { throw 'Native RDP tests failed.' }
