#!/usr/bin/env bash
# Copies the project to its public GitHub mirror: the branch main, the version
# tags, and a release page for every version in the public downloads project.
# Runs on this Mac, because GitLab runner minutes cost money.
#
#   scripts/mirror-github.sh          shows what would happen; changes nothing
#                                     on GitHub
#   scripts/mirror-github.sh --push   does it; safe to run again after a failure
#
#   --from DIR               takes main and the tags from this repository instead
#                            of origin, for a copy with other email addresses.
#                            Its files must be the same as origin's.
#   --allow-personal-email   pushes although commits or tags show an address
#                            that is not a noreply one, for anyone to read
#
# Nothing is ever forced: when GitHub has something else, this stops. Other
# branches and tags are neither pushed nor deleted. It signs in with the GitHub
# CLI (gh auth login) and stores nothing. Run it after
# scripts/release.sh publish-downloads.
set -euo pipefail

cd "$(dirname "$0")/.."
github=AquaOctet/BeatCache
github_url=https://github.com/$github.git
# As in scripts/release.sh.
downloads=90696613
downloads_api=https://gitlab.com/api/v4/projects/$downloads
version_tag='^v(0|[1-9][0-9]*)[.](0|[1-9][0-9]*)[.](0|[1-9][0-9]*)$'

die() {
  echo "mirror: $*" >&2
  exit 1
}

usage() {
  sed -n '2,19p' "$0"
  exit 2
}

push='' from=origin allow_email=''
while [ $# -gt 0 ]; do
  case $1 in
  --push) push=1 ;;
  --allow-personal-email) allow_email=1 ;;
  --from)
    [ -d "${2:-}" ] || die "--from needs the folder of a repository"
    from=$2
    shift
    ;;
  *) usage ;;
  esac
  shift
done

for tool in gh git-lfs jq shasum curl; do
  command -v "$tool" >/dev/null || die "$tool is missing"
done
tmp=$(mktemp -d)
trap 'rm -rf "${tmp:?}"' EXIT

# git and git-lfs ask gh for the password, so they use the account checked below.
export GIT_TERMINAL_PROMPT=0 GIT_CONFIG_COUNT=2 \
  GIT_CONFIG_KEY_0=credential.https://github.com.helper GIT_CONFIG_VALUE_0='' \
  GIT_CONFIG_KEY_1=credential.https://github.com.helper GIT_CONFIG_VALUE_1='!gh auth git-credential'

list_refs() { # repository, target: main and the version tags, as "object ref"
  git ls-remote --refs "$1" >"$tmp/refs" || die "could not read $1"
  awk -v tag="$version_tag" '
    $2 == "refs/heads/main" { print $1, $2 }
    { name = $2 }
    sub("^refs/tags/", "", name) && name ~ tag { print $1, $2 }' "$tmp/refs" >"$2"
}

object_of() { # list, ref; prints nothing when it is not there
  awk -v ref="$2" '$2 == ref { print $1 }' "$1"
}

check_source() {
  local object ref twin
  list_refs "$from" "$tmp/source"
  main=$(object_of "$tmp/source" refs/heads/main)
  [ -n "$main" ] || die "$from has no branch main"
  # By object, so that no local branch or tag can stand in for the real one.
  cut -d' ' -f2 "$tmp/source" | xargs git fetch -q --no-tags --no-write-fetch-head "$from"
  while read -r object ref; do
    git merge-base --is-ancestor "$object" "$main" || die "${ref#refs/tags/} is not part of main"
  done <"$tmp/source"
  [ "$from" != origin ] || return 0

  list_refs origin "$tmp/origin"
  cut -d' ' -f2 "$tmp/origin" | xargs git fetch -q --no-tags --no-write-fetch-head origin
  [ "$(cut -d' ' -f2 "$tmp/source" | sort)" = "$(cut -d' ' -f2 "$tmp/origin" | sort)" ] ||
    die "$from does not have the same version tags as origin; make the copy again"
  while read -r object ref; do
    twin=$(object_of "$tmp/origin" "$ref")
    [ "$(git rev-parse "$object^{tree}")" = "$(git rev-parse "$twin^{tree}")" ] ||
      die "$ref in $from has other files than in origin; make the copy again"
  done <"$tmp/source"
}

check_emails() {
  local object ref tagger commits tags=0
  local noreply='<([^>@]*@users[.]noreply[.](github|gitlab)[.]com|noreply@[^>]*)>'
  # Of everything that would be pushed, how much shows a real address?
  commits=$(git log --format='%H <%ae>%n%H <%ce>' "$main" |
    awk -v noreply="$noreply" 'tolower($0) !~ noreply { print $1 }' | sort -u | wc -l | tr -d ' ')
  while read -r object ref; do
    [ "$(git cat-file -t "$object")" = tag ] || continue
    tagger=$(git cat-file tag "$object" | sed -n '1,/^$/s/^tagger //p')
    grep -qiE "$noreply" <<<"$tagger" || tags=$((tags + 1))
  done <"$tmp/source"
  [ "$commits,$tags" != 0,0 ] || return 0
  echo "WARNING: $commits commits and $tags tags show a personal email address, and GitHub would show it to everyone"
  [ -z "$push" ] || [ -n "$allow_email" ] ||
    die "not pushed. Use --from with a copy that has other addresses, or --allow-personal-email"
}

push_refs() {
  local object ref there refspecs=() zero=0000000000000000000000000000000000000000
  list_refs "$github_url" "$tmp/github"
  : >"$tmp/lfs"
  while read -r object ref; do
    there=$(object_of "$tmp/github" "$ref")
    if [ "$there" = "$object" ]; then
      echo "already there: $ref"
      continue
    fi
    if [ -n "$there" ]; then
      [ "$ref" = refs/heads/main ] || die "GitHub has another ${ref#refs/tags/}, and a published tag is not moved"
      git merge-base --is-ancestor "$there" "$object" 2>/dev/null ||
        die "main on GitHub has commits that are not in $from, and is not overwritten"
    fi
    if [ -n "$push" ]; then echo "pushing: $ref"; else echo "would push: $ref (${object:0:8})"; fi
    refspecs+=("$object:$ref")
    echo "$ref $object $ref ${there:-$zero}" >>"$tmp/lfs"
  done <"$tmp/source"
  [ ${#refspecs[@]} -gt 0 ] || return 0
  if [ -z "$push" ]; then
    git lfs pre-push --dry-run "$github_url" "$github_url" <"$tmp/lfs" | sed 's/^push /would upload to LFS: /'
    return
  fi
  # The model first: GitHub refuses commits whose LFS files it does not have.
  git lfs pre-push "$github_url" "$github_url" <"$tmp/lfs"
  # Without + or --force, GitHub refuses to lose anything. All refs or none.
  git push --atomic "$github_url" "${refspecs[@]}"
}

fetch() { # address, target: what anyone gets, without signing in
  curl -q --fail --silent --show-error --location --proto =https --retry 3 --output "$2" "$1" ||
    die "could not download $1"
}

read_github_releases() {
  # Includes drafts, which an interrupted run leaves behind.
  gh api --paginate "repos/$github/releases?per_page=100" | jq -s add >"$tmp/github.json" ||
    die "could not read the releases on GitHub"
}

# The files of a release on GitHub, as in SHA256SUMS. GitHub works the checksums
# out itself, from what it has received.
github_files() { # tag
  jq -r --arg tag "$1" '.[] | select(.tag_name == $tag) | .assets[] | select(.state == "uploaded") |
    "\(.digest // "" | ltrimstr("sha256:"))  \(.name)"' "$tmp/github.json" | LC_ALL=C sort
}

link_to() { # file: its address in the downloads project
  local url
  url=$(awk -v name="$1" '$1 == name { print $2 }' "$tmp/links")
  [[ $url == "$downloads_api"/packages/generic/* ]] || die "$1 is not in the downloads project"
  echo "$url"
}

release() { # tag, whether it is the newest
  local tag=$1 newest=$2 dir=$tmp/files title count draft name hash url
  rm -rf "${dir:?}"
  mkdir "$dir"
  jq --arg tag "$tag" '.[] | select(.tag_name == $tag)' "$tmp/downloads.json" >"$tmp/release.json"
  title=$(jq -r .name "$tmp/release.json")
  jq -j .description "$tmp/release.json" >"$tmp/notes.md"
  jq -r '.assets.links[] | "\(.name) \(.url)"' "$tmp/release.json" >"$tmp/links"

  url=$(link_to SHA256SUMS)
  fetch "$url" "$dir/SHA256SUMS"
  if [ ! -s "$dir/SHA256SUMS" ] ||
    grep -qvE '^[0-9a-f]{64}  [[:alnum:]_][[:alnum:]._-]*$' "$dir/SHA256SUMS"; then
    die "SHA256SUMS of $tag is damaged"
  fi
  # The files that belong to the release: those listed, and the list.
  (cd "$dir" && cat SHA256SUMS && shasum -a 256 SHA256SUMS) | LC_ALL=C sort >"$tmp/wanted"
  [ "$(cut -c67- "$tmp/wanted" | sort)" = "$(cut -d' ' -f1 "$tmp/links" | sort)" ] ||
    die "the files of $tag in the downloads project are not those in its SHA256SUMS"

  count=$(jq --arg tag "$tag" '[.[] | select(.tag_name == $tag)] | length' "$tmp/github.json")
  [ "$count" -le 1 ] || die "GitHub has $count releases or drafts for $tag; delete the drafts there"
  draft=$(jq -r --arg tag "$tag" '.[] | select(.tag_name == $tag) | .draft' "$tmp/github.json")
  github_files "$tag" >"$tmp/there"
  if [ "$draft" = false ]; then
    cmp -s "$tmp/wanted" "$tmp/there" ||
      die "the release $tag on GitHub has other files, and a finished release is not changed"
    echo "already there: release $tag"
    return
  fi
  if [ -z "$push" ]; then
    echo "would release: $title ($tag) with"
    cut -c67- "$tmp/wanted" | sed 's/^/  /'
    return
  fi

  [ "$draft" = true ] ||
    gh release create "$tag" --repo "$github" --verify-tag --draft --title "$title" --notes-file "$tmp/notes.md" >/dev/null
  while read -r hash name <&4; do
    if grep -qxF "$hash  $name" "$tmp/there"; then
      echo "already there: $name"
      continue
    fi
    if [ "$name" != SHA256SUMS ]; then
      url=$(link_to "$name")
      echo "downloading $name"
      fetch "$url" "$dir/$name"
      (cd "$dir" && echo "$hash  $name" | shasum -a 256 --check >/dev/null) || die "$name does not match SHA256SUMS"
    fi
    echo "uploading $name"
    # --clobber replaces half a file from an interrupted run; this is a draft.
    gh release upload "$tag" "$dir/$name" --repo "$github" --clobber
  done 4<"$tmp/wanted"

  read_github_releases
  github_files "$tag" >"$tmp/there"
  cmp -s "$tmp/wanted" "$tmp/there" ||
    die "the files of $tag on GitHub do not match SHA256SUMS, so it stays a draft; run this again"
  # Last, so that nobody sees half a release.
  gh release edit "$tag" --repo "$github" --title "$title" --notes-file "$tmp/notes.md" \
    --draft=false --latest="$newest" >/dev/null
  echo "released: https://github.com/$github/releases/tag/$tag"
}

releases() {
  local tag newest
  fetch "$downloads_api/releases?per_page=100" "$tmp/downloads.json"
  read_github_releases
  sed -n 's#^[^ ]* refs/tags/##p' "$tmp/source" | sort -V >"$tmp/tags"
  jq -r '.[] | select(.upcoming_release | not) | .tag_name' "$tmp/downloads.json" >"$tmp/public"
  newest=$(grep -xF -f "$tmp/public" "$tmp/tags" | tail -1) || die "no version tag has a public release"
  while read -r tag <&3; do
    if ! grep -qxF "$tag" "$tmp/public"; then
      echo "only the tag, as it has no files in the downloads project: $tag"
    elif [ "$tag" = "$newest" ]; then
      release "$tag" true
    else
      release "$tag" false
    fi
  done 3<"$tmp/tags"
}

gh api "repos/$github" >"$tmp/repo.json" || die "cannot read $github; is gh signed in? (gh auth status)"
jq -e '.permissions.push' "$tmp/repo.json" >/dev/null || die "the account in gh may not push to $github"
echo "GitHub: $github ($(jq -r .visibility "$tmp/repo.json"))"
check_source
check_emails
push_refs
releases
[ -n "$push" ] || echo "Nothing was changed. To do this, add --push"
