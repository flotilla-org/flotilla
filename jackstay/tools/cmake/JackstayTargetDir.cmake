# Sets JACKSTAY_TARGET_DIR to the Cargo target directory that holds the
# Jackstay build of JACKSTAY_ROOT, unless it is already set (-D).
#
# Order: CARGO_TARGET_DIR (relative values resolve against JACKSTAY_ROOT, the
# directory Jackstay's scripts and CI run cargo from), then
# `cargo metadata` (target_directory; covers a workspace above JACKSTAY_ROOT,
# such as the monorepo root, and .cargo/config build.target-dir), then
# JACKSTAY_ROOT/target.
if(NOT JACKSTAY_TARGET_DIR)
  if(NOT "$ENV{CARGO_TARGET_DIR}" STREQUAL "")
    get_filename_component(JACKSTAY_TARGET_DIR "$ENV{CARGO_TARGET_DIR}" ABSOLUTE BASE_DIR "${JACKSTAY_ROOT}")
  else()
    find_program(CARGO_EXECUTABLE cargo)
    if(CARGO_EXECUTABLE)
      execute_process(
        COMMAND "${CARGO_EXECUTABLE}" metadata --format-version 1 --no-deps --offline
        WORKING_DIRECTORY "${JACKSTAY_ROOT}"
        OUTPUT_VARIABLE _jackstay_metadata
        RESULT_VARIABLE _jackstay_metadata_result
        ERROR_QUIET)
      if(_jackstay_metadata_result EQUAL 0)
        string(JSON JACKSTAY_TARGET_DIR ERROR_VARIABLE _jackstay_json_error
          GET "${_jackstay_metadata}" target_directory)
        if(_jackstay_json_error)
          unset(JACKSTAY_TARGET_DIR)
        endif()
      endif()
    endif()
    if(NOT JACKSTAY_TARGET_DIR)
      set(JACKSTAY_TARGET_DIR "${JACKSTAY_ROOT}/target")
    endif()
  endif()
  file(TO_CMAKE_PATH "${JACKSTAY_TARGET_DIR}" JACKSTAY_TARGET_DIR)
endif()
message(STATUS "Jackstay Cargo target directory: ${JACKSTAY_TARGET_DIR}")
