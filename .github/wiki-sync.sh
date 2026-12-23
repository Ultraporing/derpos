#!/bin/bash
# Builds the wiki pages from the files of the repository: README (Home), ROADMAP, CHANGELOG, CONTRIBUTING, SECURITY and
# docs/*.md (as Doc-<name>). The wiki has no text of its own: everything in it is a copy, edited in the repository.
# usage: wiki-sync.sh <repository checkout> <wiki checkout> <owner/name>
set -eu
src=$1; wiki=$2; repo=$3
raw="https://raw.githubusercontent.com/$repo/development"
blob="https://github.com/$repo/blob/development"

# links between the files become links between the pages; images and other files point to the repository
convert() {
  sed -E \
    -e "s#\]\(docs/screenshots/([^)]*)\)#](${raw}/docs/screenshots/\1)#g" \
    -e 's#\]\(docs/([a-z0-9-]+)\.md(\#[a-z0-9-]*)?\)#](Doc-\1\2)#g' \
    -e 's#\]\(([a-z0-9-]+)\.md(\#[a-z0-9-]*)?\)#](Doc-\1\2)#g' \
    -e 's#\]\(ROADMAP\.md\)#](Roadmap)#g; s#\]\(CHANGELOG\.md\)#](Changelog)#g' \
    -e 's#\]\(CONTRIBUTING\.md\)#](Contributing)#g; s#\]\(SECURITY\.md\)#](Security-policy)#g' \
    -e "s#\]\((userland/doom/README\.md|NOTICE|LICENSE)\)#](${blob}/\1)#g"
}

page() { # <file> <page>
  { [ "$2" = Home ] || { echo "> Copy of [$1]($blob/$1); edit it there."; echo; }; convert < "$src/$1"; } > "$wiki/$2.md"
}

cd "$wiki"
find . -maxdepth 1 -name '*.md' -delete
page README.md Home
page ROADMAP.md Roadmap
page CHANGELOG.md Changelog
page CONTRIBUTING.md Contributing
page SECURITY.md Security-policy
links=""
for f in "$src"/docs/*.md; do
  name=$(basename "$f" .md)
  page "docs/$name.md" "Doc-$name"
  links="$links- [$name](Doc-$name)"$'\n'
done
{
  echo '**[Home](Home)**'; echo
  echo '- [Roadmap](Roadmap)'; echo '- [Changelog](Changelog)'; echo '- [Contributing](Contributing)'
  echo '- [Security policy](Security-policy)'; echo
  echo '**Documents**'; echo; printf '%s' "$links"; echo
  echo "[Issues](https://github.com/$repo/issues) · [Milestones](https://github.com/$repo/milestones)"
} > _Sidebar.md
