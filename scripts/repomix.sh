#!/usr/bin/env bash
source "$(dirname "${BASH_SOURCE[0]}")/a.sh"
rm -rf repomix/*
mkdir -p repomix

ignore=(
  "repomix"
  ".agents"
  "scripts"
  "extra"
  "locales"
  "landing"
  "LICENSE"
  "**/*.css"
  "**/*.min.js"
  ".gitignore"
  ".github"
  "**/icons"
  "**/capabilities"
  "*.sh"
  "*.md"
  "**/init.conf.*"
)

# Locales
{
  echo "<files>"
  rg -o --no-line-number --sort path '^\s*\[\[?[^]]+\]\]?' locales -g 'ru.toml' | awk -F: '
    {
      path = $1
      sub(/^[^:]*:/, "")
      sub(/^[[:space:]]+/, "")
      if (path != prev) {
        if (prev != "") print "</file>"
        print "<file path=\"" path "\">"
        prev = path
      }
      if (!seen[path SUBSEP $0]++) print
    }
    END { if (prev != "") print "</file>" }
  '
  echo "</files>"
} > repomix/locales-categories.xml

# Frontend/Landing CSS "Compressed"
## frontend
{
  echo "<files>"
  rg -o '\.[a-zA-Z_-][a-zA-Z0-9_-]*' frontend/ -g '*.css' | sort -u | awk -F: '
    $1 != prev { if (prev != "") print "</file>"; print "<file path=\"" $1 "\">"; prev = $1 }
    { print $2 }
    END { if (prev != "") print "</file>" }
  '
  echo "</files>"
} > repomix/frontend-css-classes.xml

## landing
{
  echo "<files>"
  rg -o '\.[a-zA-Z_-][a-zA-Z0-9_-]*' frontend/css/monochrome.css landing/ -g '*.css' | sort -u | awk -F: '
    $1 != prev { if (prev != "") print "</file>"; print "<file path=\"" $1 "\">"; prev = $1 }
    { print $2 }
    END { if (prev != "") print "</file>" }
  '
  echo "</files>"
} > repomix/landing-css-classes.xml

# Frontend
repomix \
  --include frontend \
  -i "$(IFS=,; printf '%s' "${ignore[*]}")" \
  -o repomix/frontend.xml \
  --quiet

# Backend
repomix \
  -i "$(IFS=,; printf '%s' "${ignore[*]}"),frontend" \
  -o repomix/backend.xml \
  --quiet

# Backend + Frontend
repomix \
  -i "$(IFS=,; printf '%s' "${ignore[*]}")" \
  -o repomix/project-context.xml \
  --token-count-tree
