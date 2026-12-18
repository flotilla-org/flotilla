/* A Vulkan driver (ICD) for one test: vulkan::tests::vulkan_driver_is_loaded_once.
 *
 * Like NVIDIA's driver it is not safe to load twice in one process, so it
 * aborts when loaded a second time (flotilla-org/flotilla#4903). The process
 * environment carries the load count, because the library's own memory goes
 * when it is unloaded. It offers one physical device with
 * VK_EXT_image_drm_format_modifier and four B8G8R8A8 modifiers: one repeated
 * and one that cannot be sampled. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef int32_t VkResult;

#define VK_SUCCESS 0
#define VK_INCOMPLETE 5
#define VK_ERROR_INITIALIZATION_FAILED (-3)
#define LOADER_MAGIC 0x01CDC0DEu
#define STRUCTURE_TYPE_DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT 1000158006u
#define FORMAT_FEATURE_SAMPLED_IMAGE_BIT 0x1u

typedef struct {
  char extensionName[256];
  uint32_t specVersion;
} VkExtensionProperties;

/* Dispatchable handles start with a pointer the loader writes its table to. */
typedef struct {
  uintptr_t loader_data;
} DispatchableHandle;

typedef struct {
  uint32_t sType;
  void *pNext;
} StructureHeader;

typedef struct {
  uint64_t drmFormatModifier;
  uint32_t drmFormatModifierPlaneCount;
  uint32_t drmFormatModifierTilingFeatures;
} DrmFormatModifierProperties;

typedef struct {
  uint32_t sType;
  void *pNext;
  uint32_t drmFormatModifierCount;
  DrmFormatModifierProperties *pDrmFormatModifierProperties;
} DrmFormatModifierPropertiesList;

static DispatchableHandle physical_device = {LOADER_MAGIC};

__attribute__((constructor)) static void fake_vulkan_driver_loaded(void) {
  const char *loads = getenv("JACKSTAY_FAKE_VULKAN_DRIVER_LOADS");
  if (loads != NULL) {
    fprintf(stderr, "fake Vulkan driver loaded again after %s load(s)\n", loads);
    abort();
  }
  setenv("JACKSTAY_FAKE_VULKAN_DRIVER_LOADS", "1", 1);
}

static VkResult one_extension(const char *name, uint32_t *count, VkExtensionProperties *properties) {
  if (properties == NULL) {
    *count = 1;
    return VK_SUCCESS;
  }
  if (*count < 1) {
    return VK_INCOMPLETE;
  }
  memset(properties, 0, sizeof(*properties));
  strncpy(properties->extensionName, name, sizeof(properties->extensionName) - 1);
  properties->specVersion = 1;
  *count = 1;
  return VK_SUCCESS;
}

static VkResult enumerate_instance_extensions(const char *layer, uint32_t *count, VkExtensionProperties *properties) {
  (void)layer;
  return one_extension("VK_KHR_get_physical_device_properties2", count, properties);
}

static VkResult create_instance(const void *info, const void *allocator, void **instance) {
  (void)info;
  (void)allocator;
  DispatchableHandle *handle = calloc(1, sizeof(*handle));
  if (handle == NULL) {
    return VK_ERROR_INITIALIZATION_FAILED;
  }
  handle->loader_data = LOADER_MAGIC;
  *instance = handle;
  return VK_SUCCESS;
}

static void destroy_instance(void *instance, const void *allocator) {
  (void)allocator;
  free(instance);
}

static VkResult enumerate_physical_devices(void *instance, uint32_t *count, void **devices) {
  (void)instance;
  if (devices == NULL) {
    *count = 1;
    return VK_SUCCESS;
  }
  if (*count < 1) {
    return VK_INCOMPLETE;
  }
  devices[0] = &physical_device;
  *count = 1;
  return VK_SUCCESS;
}

static VkResult enumerate_device_extensions(void *device, const char *layer, uint32_t *count,
                                            VkExtensionProperties *properties) {
  (void)device;
  (void)layer;
  return one_extension("VK_EXT_image_drm_format_modifier", count, properties);
}

static void get_format_properties2(void *device, uint32_t format, StructureHeader *properties) {
  (void)device;
  (void)format;
  static const DrmFormatModifierProperties offered[] = {
      {0x0300000000606010ull, 1, FORMAT_FEATURE_SAMPLED_IMAGE_BIT},
      {0, 1, FORMAT_FEATURE_SAMPLED_IMAGE_BIT},
      {0x0300000000606010ull, 1, FORMAT_FEATURE_SAMPLED_IMAGE_BIT},
      {0x0300000000606011ull, 1, 0},
  };
  const uint32_t offered_count = sizeof(offered) / sizeof(offered[0]);
  for (StructureHeader *next = properties->pNext; next != NULL; next = next->pNext) {
    if (next->sType != STRUCTURE_TYPE_DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT) {
      continue;
    }
    DrmFormatModifierPropertiesList *list = (DrmFormatModifierPropertiesList *)next;
    if (list->pDrmFormatModifierProperties == NULL) {
      list->drmFormatModifierCount = offered_count;
      continue;
    }
    uint32_t written = list->drmFormatModifierCount < offered_count ? list->drmFormatModifierCount : offered_count;
    memcpy(list->pDrmFormatModifierProperties, offered, written * sizeof(offered[0]));
    list->drmFormatModifierCount = written;
  }
}

static VkResult create_device(void) {
  return VK_ERROR_INITIALIZATION_FAILED;
}

static void unused_query(void) {}

static const void *get_device_proc_addr(void *device, const char *name) {
  (void)device;
  (void)name;
  return NULL;
}

const void *vk_icdGetInstanceProcAddr(void *instance, const char *name) {
  (void)instance;
  static const struct {
    const char *name;
    const void *function;
  } commands[] = {
      {"vkCreateInstance", (const void *)create_instance},
      {"vkDestroyInstance", (const void *)destroy_instance},
      {"vkEnumerateInstanceExtensionProperties", (const void *)enumerate_instance_extensions},
      {"vkEnumeratePhysicalDevices", (const void *)enumerate_physical_devices},
      {"vkEnumerateDeviceExtensionProperties", (const void *)enumerate_device_extensions},
      {"vkGetPhysicalDeviceFormatProperties2", (const void *)get_format_properties2},
      {"vkGetPhysicalDeviceFormatProperties2KHR", (const void *)get_format_properties2},
      {"vkCreateDevice", (const void *)create_device},
      {"vkGetDeviceProcAddr", (const void *)get_device_proc_addr},
      {"vkGetInstanceProcAddr", (const void *)vk_icdGetInstanceProcAddr},
      /* The loader requires these to exist; the tests never call them. */
      {"vkGetPhysicalDeviceProperties", (const void *)unused_query},
      {"vkGetPhysicalDeviceFeatures", (const void *)unused_query},
      {"vkGetPhysicalDeviceQueueFamilyProperties", (const void *)unused_query},
      {"vkGetPhysicalDeviceMemoryProperties", (const void *)unused_query},
      {"vkGetPhysicalDeviceFormatProperties", (const void *)unused_query},
      {"vkGetPhysicalDeviceImageFormatProperties", (const void *)unused_query},
      {"vkGetPhysicalDeviceSparseImageFormatProperties", (const void *)unused_query},
  };
  for (size_t index = 0; index < sizeof(commands) / sizeof(commands[0]); index++) {
    if (strcmp(name, commands[index].name) == 0) {
      return commands[index].function;
    }
  }
  return NULL;
}

VkResult vk_icdNegotiateLoaderICDInterfaceVersion(uint32_t *version) {
  if (*version > 5) {
    *version = 5;
  }
  return VK_SUCCESS;
}
