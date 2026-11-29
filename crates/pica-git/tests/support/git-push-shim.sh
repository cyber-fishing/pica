#!/bin/sh
# Stands in for `git` in Pica's tests (pica_git::testing::push_shim). Every
# command runs the real git with the same arguments, except `push`, which runs
# `git send-pack`. send-pack runs no pre-push hook, and pass-through never hands
# git the subcommand `push`, so no test can reach a real `git push`.
#
# A `send-pack` the code under test asks for itself (Pica's send-pack push
# command) runs as asked, under the same rule as a rewritten push.
#
# Only local paths and file:// remotes are accepted, for either command. Other
# remotes exit 2 before git is asked anything, and the URL is never printed: it
# may hold a secret. A remote name resolves as git does (remote.<name>.pushurl,
# then remote.<name>.url); send-pack takes an address, which is used as it is.
# Only the forms Pica and the fixtures build are accepted; anything else exits 2,
# so drift is caught. --porcelain is refused because nothing reads its output.

die() { printf 'git-push-shim: %s\n' "$*" >&2; exit 2; }

# The subcommand is the first word after the leading global options. An unknown
# global option exits 2 rather than guessing where the subcommand is.
sub= skip=
for arg do
  if [ -n "$skip" ]; then
    skip=
  else
    case $arg in
      -c | -C) skip=1 ;;
      --literal-pathspecs | --no-optional-locks | --no-pager) ;;
      -*) die "unexpected global option $arg" ;;
      *)
        sub=$arg
        break
        ;;
    esac
  fi
done
case $sub in
  push | send-pack) ;;
  remote-http | remote-https)
    # Only loopback http remotes are allowed in tests; never touch the network.
    url=
    for arg do
      url=$arg
    done
    case $url in
      http://127.0.0.1:* | http://localhost:*) exec git "$@" ;;
      *) die "only loopback http remotes are used in tests" ;;
    esac
    ;;
  *) exec git "$@" ;;
esac

# Drop the leading global options. -C changes the directory, as for git; -c has
# no meaning for send-pack.
while [ "$1" != "$sub" ]; do
  case $1 in
    -C)
      cd -- "$2" || die "cannot enter $2"
      shift
      ;;
    -c) shift ;;
  esac
  shift
done
shift

# Options may come in any order until `--`. The two words left are the remote
# and one refspec. send-pack takes none of push's other options: it has no hook
# to skip, never recurses into submodules, forces only under a lease, and
# leaves the upstream to Pica, so for it those exit 2.
endopts= quiet= force= leased= lease= upstream= npos=0 remote= refspec=
for arg do
  case $endopts,$arg in
    ,--) endopts=1 ;;
    ,--quiet) quiet=1 ;;
    ,--force-with-lease=*)
      leased=1
      lease=${arg#--force-with-lease=}
      ;;
    ,-q | ,--no-verify | ,--recurse-submodules=no | ,-f | ,--force | ,-u | ,--set-upstream)
      [ "$sub" = push ] || die "send-pack takes no $arg"
      case $arg in
        -q) quiet=1 ;;
        # send-pack never recurses, so the flag is dropped.
        --no-verify | --recurse-submodules=no) ;;
        -f | --force) force=1 ;;
        -u | --set-upstream) upstream=1 ;;
      esac
      ;;
    ,-*) die "unsupported $sub option $arg" ;;
    *)
      case $npos in
        0) remote=$arg ;;
        1) refspec=$arg ;;
        *) die "$sub takes one remote and one refspec" ;;
      esac
      npos=$((npos + 1))
      ;;
  esac
done
[ "$npos" = 2 ] || die "$sub takes one remote and one refspec"

# A configured remote name resolves to its push URL. Anything else is a URL or a
# path, as git treats it. send-pack is given an address, which stands as it is.
named= url=$remote
if [ "$sub" = push ] && configured=$(git config --get "remote.$remote.url" 2>/dev/null); then
  named=1
  url=$configured
  pushurl=$(git config --get "remote.$remote.pushurl" 2>/dev/null) && url=$pushurl
fi
case $url in
  file:///*) path=${url#file://} ;;
  *://* | file:*) die "only local paths and file:// remotes are used in tests" ;;
  */*:*) path=$url ;;
  *:*) die "scp-style remotes are not used in tests" ;;
  *) path=$url ;;
esac
case $path in '' | -*) die "refusing a remote that is empty or looks like an option" ;; esac

# A leading `+` forces the update, as in git. The destination must be a branch.
case $refspec in +*) force=1 refspec=${refspec#+} ;; esac
case $refspec in
  *:*) src=${refspec%%:*} dst=${refspec#*:} ;;
  *) src=$refspec dst=refs/heads/$refspec ;;
esac
case $src in '') die "a push without a source is not supported" ;; esac
case $dst in refs/heads/?*) ;; *) die "the destination must be refs/heads/<branch>" ;; esac
branch=${dst#refs/heads/}

set -- send-pack
[ -z "$quiet" ] || set -- "$@" --quiet
[ -z "$force" ] || set -- "$@" --force
[ -z "$leased" ] || set -- "$@" "--force-with-lease=$lease"
set -- "$@" "$path" "$src:$dst"
git "$@" || {
  status=$?
  # send-pack reports rejected ref updates as 255; git push exposes 1.
  [ "$status" -ne 255 ] || status=1
  exit "$status"
}

# As git push does: a configured remote's tracking ref follows the push, and -u
# records the branch's upstream.
if [ -n "$named" ]; then
  sha=$(git rev-parse --verify --quiet "$src^{commit}") || die "cannot resolve $src"
  git update-ref "refs/remotes/$remote/$branch" "$sha" ||
    die "cannot update the remote-tracking ref"
  if [ -n "$upstream" ] && git show-ref --verify --quiet "refs/heads/$src"; then
    git config "branch.$src.remote" "$remote" &&
      git config "branch.$src.merge" "refs/heads/$branch" ||
      die "cannot record the upstream"
  fi
fi
