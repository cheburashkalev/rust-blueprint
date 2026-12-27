$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    $output = cargo metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed' }
    $metadata = $output | ConvertFrom-Json
    $edges = @{
        'blueprint-domain' = @()
        'blueprint-compiler' = @('blueprint-domain')
        'blueprint-application' = @('blueprint-domain', 'blueprint-compiler')
        'blueprint-infrastructure' = @('blueprint-application', 'blueprint-domain')
        'blueprint-editor' = @('blueprint-application', 'blueprint-domain')
        'blueprint-app' = @('blueprint-application', 'blueprint-infrastructure', 'blueprint-editor')
    }
    $testEdges = @{
        'blueprint-infrastructure' = @('blueprint-application')
        'blueprint-editor' = @('blueprint-application', 'blueprint-infrastructure')
    }
    if ($metadata.workspace_members.Count -ne $edges.Count -or
        (Compare-Object @($edges.Keys) @($metadata.packages.name))) {
        throw 'Unexpected workspace members'
    }
    if (Compare-Object $metadata.workspace_members $metadata.workspace_default_members) {
        throw 'Tests at the workspace root must cover all packages'
    }
    foreach ($package in $metadata.packages) {
        $name = $package.name
        foreach ($dependency in $package.dependencies) {
            if (!$dependency.path -and !$edges.ContainsKey($dependency.name)) { continue }
            $allowed = $edges[$name]
            if ($dependency.kind -eq 'dev') { $allowed = $testEdges[$name] }
            if ($dependency.kind -eq 'build' -or !$dependency.path -or
                $dependency.name -notin $allowed) {
                throw "Unexpected dependency $name -> $($dependency.name) ($($dependency.kind))"
            }
        }
        Write-Output "$name OK"
    }
    $tree = cargo tree --locked --edges normal,build --prefix none -p blueprint-application
    if ($LASTEXITCODE -ne 0) { throw 'cargo tree failed' }
    if ($tree -match '^(gpui(_platform)?|blueprint-(editor|infrastructure|app)) ') {
        throw 'The application dependency tree contains a platform or UI adapter'
    }
} finally {
    Pop-Location
}
