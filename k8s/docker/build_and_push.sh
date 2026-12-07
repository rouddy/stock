#!/usr/bin/env bash
set -euo pipefail

repo_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
docker_dir="$repo_dir/k8s/docker"
kustomization="$repo_dir/k8s/app/kustomization.yaml"
image="${IMAGE:-rouddy/stock}"
platforms="${PLATFORMS:-linux/amd64}"
tag="${TAG:-$(git -C "$repo_dir" rev-parse --short HEAD)-$(date -u +%Y%m%dT%H%M%SZ)}"

if [[ ! "$image" =~ ^[a-z0-9][a-z0-9._/:-]*$ || ! "$tag" =~ ^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$ || "$tag" == unpublished ]]; then
  echo 'IMAGE에는 태그 없는 이미지 경로를, TAG에는 사용할 이미지 태그를 지정하세요.' >&2
  exit 1
fi

if docker buildx imagetools inspect "$image:$tag" >/dev/null 2>&1; then
  echo "$image:$tag 이미지를 이미 게시했습니다." >&2
  exit 1
fi

docker buildx build --platform "$platforms" --file "$docker_dir/Dockerfile" \
  --tag "$image:$tag" --push "$repo_dir"

# 푸시가 끝난 뒤에만 배포 이미지 경로와 태그를 갱신한다.
updated="$(mktemp "$kustomization.XXXXXX")"
trap 'rm -f "$updated"' EXIT
sed -e "s|^    newName: .*|    newName: $image|" \
    -e "s|^    newTag: .*|    newTag: \"$tag\"|" \
    "$kustomization" > "$updated"
chmod 644 "$updated"
mv "$updated" "$kustomization"
echo "$image:$tag 이미지를 게시했습니다."
