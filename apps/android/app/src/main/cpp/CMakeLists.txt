cmake_minimum_required(VERSION 3.22.1)
project("prismlink_aaudio" LANGUAGES CXX)

add_library(prismlink_aaudio SHARED oboe_aaudio_bridge.cpp)

target_compile_features(prismlink_aaudio PRIVATE cxx_std_20)
target_compile_options(prismlink_aaudio PRIVATE -Wall -Wextra -Werror -O3 -fno-exceptions -fno-rtti)

# Android 15/16 16 KB ELF LOAD segment alignment + static C++ STL
target_link_options(prismlink_aaudio PRIVATE
    -static-libstdc++
    -Wl,-z,max-page-size=16384
    -Wl,-z,common-page-size=16384
)

find_library(AAUDIO_LIB aaudio)
find_library(LOG_LIB log)

target_link_libraries(prismlink_aaudio PRIVATE ${AAUDIO_LIB} ${LOG_LIB})
