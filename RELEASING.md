# Releasing pnjet

## Release verification

Before tagging a release, run the [oracle workflow](https://github.com/moradology/pnjet/actions/workflows/oracle.yml)
manually on the candidate commit. Its **Verify release candidate** job requires
the differential check to pass on that commit and runs
`cargo publish --dry-run`; it does not publish.
