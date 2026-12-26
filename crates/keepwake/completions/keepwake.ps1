Register-ArgumentCompleter -Native -CommandName keepwake -ScriptBlock {
    param($wordToComplete, $commandAst, $cursorPosition)

    $commands = 'start', 'status', 'stop', 'tray', 'completions', 'help'
    $help = '-h', '--help'
    # The words before the one that the cursor is on.
    $before = @($commandAst.CommandElements |
            Where-Object { $_.Extent.EndOffset -lt $cursorPosition } |
            ForEach-Object { $_.ToString() })

    $words = if ($before.Count -le 1) {
        $commands + $help + '--version'
    } else {
        switch ($before[1]) {
            'start' {
                if ($before[-1] -notin '--until', '--while') {
                    '-b', '--background', '-d', '--display', '-l', '--lid', '--until', '--while' + $help
                }
            }
            'completions' { if ($before.Count -eq 2) { 'bash', 'zsh', 'fish', 'powershell' + $help } }
            'help' { if ($before.Count -eq 2) { $commands } }
            { $_ -in 'status', 'stop', 'tray' } { $help }
        }
    }
    $words | Where-Object { $_ -like "$wordToComplete*" } | ForEach-Object {
        [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)
    }
}
