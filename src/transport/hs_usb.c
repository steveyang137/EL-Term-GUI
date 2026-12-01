/* Keep libusb's native descriptor layout on the C side of the ABI. */
#include <libusb.h>
#include <uchar.h>

struct hs_connection {
    libusb_context *ctx;
    libusb_device_handle *handle;
};

/* Compare complete UTF-16 descriptors, including their length. */
static int string_matches(libusb_device_handle *handle, uint8_t index, const uint16_t *expected,
                          size_t count) {
    unsigned char buf[256];
    if (!index || !count || count > 126)
        return 0;
    int n = libusb_get_string_descriptor(handle, 0, 0, buf, sizeof buf);
    if (n < 4 || buf[1] != LIBUSB_DT_STRING)
        return 0;
    uint16_t language = buf[2] | ((uint16_t)buf[3] << 8);
    n = libusb_get_string_descriptor(handle, index, language, buf, sizeof buf);
    if (n != (int)(2 + 2 * count) || buf[0] != n || buf[1] != LIBUSB_DT_STRING)
        return 0;
    for (size_t i = 0; i < count; ++i) {
        if ((buf[2 + 2 * i] | ((uint16_t)buf[3 + 2 * i] << 8)) != expected[i])
            return 0;
    }
    return 1;
}

static int has_fifo_endpoint(libusb_device *device) {
    struct libusb_config_descriptor *config;
    if (libusb_get_active_config_descriptor(device, &config) < 0)
        return 0;
    int found = 0;
    if (config->bConfigurationValue == 1 && config->bNumInterfaces == 1 &&
        config->interface[0].num_altsetting == 1) {
        const struct libusb_interface_descriptor *iface = config->interface[0].altsetting;
        if (iface->bInterfaceNumber == 0 && iface->bAlternateSetting == 0 &&
            iface->bInterfaceClass == LIBUSB_CLASS_VENDOR_SPEC) {
            for (int i = 0; i < iface->bNumEndpoints; ++i) {
                const struct libusb_endpoint_descriptor *ep = &iface->endpoint[i];
                if (ep->bEndpointAddress == 0x02 && ep->bmAttributes == LIBUSB_TRANSFER_TYPE_BULK &&
                    ep->wMaxPacketSize == 512)
                    found = 1;
            }
        }
    }
    libusb_free_config_descriptor(config);
    return found;
}

/* Called only after selection by unique EEPROM serial in sysfs. The bus address
 * may have been recycled since discovery, so verify the actual handle again. */
const char *elhs_open(uint8_t bus, uint8_t address, const uint16_t *serial, size_t serial_len,
                      struct hs_connection *out) {
    libusb_device **devices = NULL;
    int rc = libusb_init(&out->ctx);
    if (rc < 0)
        return libusb_error_name(rc);
    ssize_t count = libusb_get_device_list(out->ctx, &devices);
    const char *error = count < 0 ? libusb_error_name((int)count) : "device disappeared";
    for (ssize_t i = 0; i < count; ++i) {
        libusb_device *dev = devices[i];
        if (libusb_get_bus_number(dev) != bus || libusb_get_device_address(dev) != address)
            continue;
        struct libusb_device_descriptor desc;
        if (libusb_get_device_descriptor(dev, &desc) < 0 || desc.idVendor != 0x0403 ||
            desc.idProduct != 0x6014)
            break;
        rc = libusb_open(dev, &out->handle);
        if (rc < 0) {
            error = libusb_error_name(rc);
            break;
        }
        static const char16_t product[] = u"EL-Term HS R3";
        if (!string_matches(out->handle, desc.iProduct, product,
                            sizeof product / sizeof *product - 1) ||
            !string_matches(out->handle, desc.iSerialNumber, serial, serial_len)) {
            error = "EEPROM identity changed or unreadable";
            break;
        }
        if (libusb_get_device_speed(dev) != LIBUSB_SPEED_HIGH || !has_fifo_endpoint(dev)) {
            error = "expected high-speed interface 0 alt 0 with 512-byte bulk OUT endpoint 0x02";
            break;
        }
        rc = libusb_set_auto_detach_kernel_driver(out->handle, 1);
        if (rc == 0)
            rc = libusb_claim_interface(out->handle, 0);
        error = rc < 0 ? libusb_error_name(rc) : NULL;
        break;
    }
    if (devices)
        libusb_free_device_list(devices, 1);
    if (error) {
        if (out->handle)
            libusb_close(out->handle);
        libusb_exit(out->ctx);
    }
    return error;
}

void elhs_close(struct hs_connection *conn) {
    libusb_release_interface(conn->handle, 0);
    libusb_close(conn->handle);
    libusb_exit(conn->ctx);
}
